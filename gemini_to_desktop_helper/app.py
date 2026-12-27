import asyncio
import base64
import ctypes
import ctypes.wintypes as wintypes
import math
import queue
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path
import tkinter as tk

import cv2
import edge_tts
import mss
import numpy as np
import pystray
import sounddevice as sd
import speech_recognition as sr
from PIL import Image, ImageDraw, ImageTk

from actions import (
    KNOWN_FOLDERS,
    SYSTEM_APPS,
    _find_app,
    enable_dpi_awareness,
    focus_hwnd,
    release_all_holds,
    run_actions,
)
from brain import AntigravityBrain

VOICE_NAME = "en-US-AvaNeural"
SAMPLE_RATE = 16000
BLOCK_SIZE = 1600  # 0.1s per chunk
VK_F8 = 0x77
VK_ESCAPE = 0x1B
MAX_AGENT_STEPS = 30
TOAST_DURATION_MS = 4000
TRANSPARENT_KEY = "#010101"
WINDOW_TITLE = "Glass Assistant"

WAKE_WORDS = ("hey assistant", "assistant", "computer", "hey siri", "siri", "jarvis")
STOP_PHRASES = {
    "stop",
    "stop it",
    "stop now",
    "please stop",
    "cancel",
    "cancel that",
    "abort",
    "quit",
    "halt",
    "never mind",
    "nevermind",
    "enough",
    "thanks",
    "thank you",
    "bye",
    "goodbye",
    "that's all",
    "thats all",
    "no thanks",
    "all good",
    "i'm good",
    "im good",
    "nope",
    "done",
}

INSTANT_COMMANDS: dict[str, tuple[str, list[dict]]] = {
    "walk": ("Walking forward.", [{"type": "hold_start", "keys": "w"}]),
    "walk forward": ("Walking forward.", [{"type": "hold_start", "keys": "w"}]),
    "keep walking": ("Walking forward.", [{"type": "hold_start", "keys": "w"}]),
    "go forward": ("Walking forward.", [{"type": "hold_start", "keys": "w"}]),
    "sprint": ("Sprinting.", [{"type": "hold_start", "keys": "t+w"}]),
    "run": ("Sprinting.", [{"type": "hold_start", "keys": "t+w"}]),
    "keep running": ("Sprinting.", [{"type": "hold_start", "keys": "t+w"}]),
    "walk back": ("Walking back.", [{"type": "hold_start", "keys": "s"}]),
    "back up": ("Walking back.", [{"type": "hold_start", "keys": "s"}]),
    "jump": ("Jumping.", [{"type": "keys", "keys": "space", "hold_seconds": 0.15}]),
    "sneak": ("Sneaking.", [{"type": "hold_start", "keys": "shift"}]),
    "crouch": ("Sneaking.", [{"type": "hold_start", "keys": "shift"}]),
    "keep mining": ("Mining.", [{"type": "hold_start", "mouse": "left"}]),
    "auto mine": ("Mining.", [{"type": "hold_start", "mouse": "left"}]),
    "turn left": ("Turning left.", [{"type": "camera", "yaw_degrees": -90}]),
    "look left": ("Looking left.", [{"type": "camera", "yaw_degrees": -45}]),
    "turn right": ("Turning right.", [{"type": "camera", "yaw_degrees": 90}]),
    "look right": ("Looking right.", [{"type": "camera", "yaw_degrees": 45}]),
    "turn around": ("Turning around.", [{"type": "camera", "yaw_degrees": 180}]),
    "look up": ("Looking up.", [{"type": "camera", "pitch_degrees": 30}]),
    "look down": ("Looking down.", [{"type": "camera", "pitch_degrees": -30}]),
    "open inventory": ("Opening inventory.", [{"type": "keys", "keys": "e"}]),
    "close inventory": ("Closing inventory.", [{"type": "keys", "keys": "esc"}]),
}


def _is_stop_command(text: str) -> bool:
    cleaned = " ".join(text.strip().lower().strip(".,!?-").split())
    return cleaned in STOP_PHRASES


_END_CONVERSATION_PHRASES = (
    "turn back into a dot",
    "back into a dot",
    "done with you",
    "that's all",
    "thats all",
    "you can go now",
    "bye",
    "goodbye",
    "good bye",
    "see you",
    "nevermind",
    "never mind",
    "stop listening",
)


_LOG_PATH = Path(tempfile.gettempdir()) / "siri_agy_helper" / "glass_assistant.log"


def _log_event(msg: str) -> None:
    try:
        _LOG_PATH.parent.mkdir(parents=True, exist_ok=True)
        ts = time.strftime("%H:%M:%S")
        with _LOG_PATH.open("a", encoding="utf-8") as fh:
            fh.write(f"[{ts}] {msg}\n")
    except Exception:
        pass


def _should_continue_conversation(
    reply: str,
    actions: list[dict],
    expect_reply: bool,
    user_text: str = "",
    end_conversation: bool = False,
) -> bool:
    if end_conversation:
        return False
    lowered_user = " ".join(user_text.strip().lower().strip(".,!?-").split())
    if lowered_user and any(p in lowered_user for p in _END_CONVERSATION_PHRASES):
        return False
    if expect_reply or reply.rstrip().endswith("?"):
        return True
    # Conversational replies with no desktop actions stay open for follow-ups
    if not actions and reply.strip().lower() not in ("stopped.", "done."):
        return True
    return False


_CAMERA_ON_PHRASES = (
    "camera on",
    "turn on camera",
    "turn on the camera",
    "turn camera on",
    "start camera",
    "open camera",
    "look at me",
    "watch me",
    "see me",
    "use camera",
    "webcam on",
)
_CAMERA_OFF_PHRASES = (
    "camera off",
    "turn off camera",
    "turn off the camera",
    "turn camera off",
    "stop camera",
    "close camera",
    "stop looking",
    "stop watching",
    "webcam off",
)


_CAMERA_VIEW_PHRASES = (
    "what am i doing",
    "what am i looking at",
    "what am i pointing at",
    "what do you see",
    "what can you see",
    "what am i holding",
    "what am i wearing",
    "whats around me",
    "what's around me",
    "what is around me",
    "describe what you see",
)


def _needs_camera_view(text: str) -> bool:
    cleaned = " ".join(text.strip().lower().strip(".,!?-").split())
    return any(p in cleaned for p in _CAMERA_VIEW_PHRASES)


def _is_visual_question(text: str) -> bool:
    raw = text.strip()
    cleaned = " ".join(raw.lower().strip(".,!?-").split())
    return "?" in raw or cleaned.startswith(("what", "who", "where", "how", "describe", "tell me what"))


def _match_camera_command(text: str) -> str | None:
    raw = text.strip()
    cleaned = " ".join(raw.lower().strip(".,!?-").split())
    if "?" in raw or cleaned.startswith(("is ", "are ", "do ", "does ", "did ", "was ")):
        return None
    if any(p in cleaned for p in _CAMERA_OFF_PHRASES):
        return "off"
    if "camera" in cleaned and any(w in cleaned for w in ("stop", "off", "close", "disable", "hide")):
        return "off"
    if any(p in cleaned for p in _CAMERA_ON_PHRASES):
        return "on"
    if "camera" in cleaned and any(w in cleaned for w in ("use", "open", "start", "on", "enable", "show")):
        return "on"
    return None


def _match_instant_command(text: str) -> tuple[str, list[dict]] | None:
    cleaned = " ".join(text.strip().lower().strip(".,!?-").split())
    if cleaned in INSTANT_COMMANDS:
        return INSTANT_COMMANDS[cleaned]

    for prefix in ("open ", "launch ", "start "):
        if cleaned.startswith(prefix):
            target = cleaned[len(prefix) :].strip()
            for lead in ("my ", "the "):
                if target.startswith(lead):
                    target = target[len(lead) :].strip()
            if not target or any(sep in target for sep in (" and ", " then ", " to ")):
                return None
            base = target
            for suffix in (" folder", " app", " application", " game"):
                if base.endswith(suffix):
                    base = base[: -len(suffix)].strip()
            if base in KNOWN_FOLDERS or base in SYSTEM_APPS or _find_app(base) is not None:
                return f"Opening {base}.", [{"type": "open", "target": target}]
    return None


def _mci_send(command: str) -> str:
    buf = ctypes.create_unicode_buffer(256)
    ctypes.windll.winmm.mciSendStringW(command, buf, 255, 0)
    return buf.value


_GSMTC_HEADER = """
Add-Type -AssemblyName System.Runtime.WindowsRuntime
$asTaskGeneric = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object { $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1' })[0]
function Await($WinRtTask, $ResultType) {
    $asTask = $asTaskGeneric.MakeGenericMethod($ResultType)
    $netTask = $asTask.Invoke($null, @($WinRtTask))
    $netTask.Wait(-1) | Out-Null
    $netTask.Result
}
$mgr = Await ([Windows.Media.Control.GlobalSystemMediaTransportControlsSessionManager, Windows.Media.Control, ContentType=WindowsRuntime]::RequestAsync()) ([Windows.Media.Control.GlobalSystemMediaTransportControlsSessionManager])
"""


def _run_gsmtc_ps(body: str) -> list[str] | None:
    try:
        ps = _GSMTC_HEADER + "\n" + body
        enc = base64.b64encode(ps.encode("utf-16-le")).decode("ascii")
        res = subprocess.run(
            ["powershell", "-NoProfile", "-EncodedCommand", enc],
            capture_output=True,
            text=True,
            timeout=3.0,
            creationflags=subprocess.CREATE_NO_WINDOW,
        )
        if res.returncode != 0:
            return None
        return [line.strip() for line in res.stdout.splitlines() if line.strip()]
    except Exception:
        return None


def _gsmtc_pause_playing() -> list[str] | None:
    """Pause any currently Playing GSMTC media sessions; returns paused app IDs, or None on error."""
    body = """
foreach ($s in $mgr.GetSessions()) {
    $pb = $s.GetPlaybackInfo()
    if ($pb.PlaybackStatus -eq 'Playing') {
        $ok = Await ($s.TryPauseAsync()) ([bool])
        if ($ok) { Write-Output $s.SourceAppUserModelId }
    }
}
"""
    return _run_gsmtc_ps(body)


def _gsmtc_resume_sessions(app_ids: list[str]) -> bool:
    """Resume only GSMTC sessions that we previously paused."""
    if not app_ids:
        return True
    escaped = ", ".join("'" + aid.replace("'", "''") + "'" for aid in app_ids)
    body = f"""
$targets = @({escaped})
foreach ($s in $mgr.GetSessions()) {{
    if ($targets -contains $s.SourceAppUserModelId) {{
        $pb = $s.GetPlaybackInfo()
        if ($pb.PlaybackStatus -ne 'Playing') {{
            $ok = Await ($s.TryPlayAsync()) ([bool])
            if ($ok) {{ Write-Output $s.SourceAppUserModelId }}
        }}
    }}
}}
"""
    out = _run_gsmtc_ps(body)
    return out is not None


def _mute_system_output(mute: bool) -> int | None:
    """Mute or unmute default Windows audio output; returns previous mute state (0/1) or None."""
    try:
        import comtypes
        from comtypes import CLSCTX_ALL, GUID, COMMETHOD, HRESULT
        from ctypes import POINTER, c_float, c_int

        class _IAudioEndpointVolume(comtypes.IUnknown):
            _iid_ = GUID("{5CDF2C82-841E-4546-9722-0CF74078229A}")
            _methods_ = [
                COMMETHOD([], HRESULT, "RegisterControlChangeNotify", (["in"], ctypes.c_void_p, "pNotify")),
                COMMETHOD([], HRESULT, "UnregisterControlChangeNotify", (["in"], ctypes.c_void_p, "pNotify")),
                COMMETHOD([], HRESULT, "GetChannelCount", (["out"], POINTER(ctypes.c_uint), "pnChannelCount")),
                COMMETHOD([], HRESULT, "SetMasterVolumeLevel", (["in"], c_float, "fLevelDB"), (["in"], POINTER(GUID), "pguidEventContext")),
                COMMETHOD([], HRESULT, "SetMasterVolumeLevelScalar", (["in"], c_float, "fLevel"), (["in"], POINTER(GUID), "pguidEventContext")),
                COMMETHOD([], HRESULT, "GetMasterVolumeLevel", (["out"], POINTER(c_float), "pfLevelDB")),
                COMMETHOD([], HRESULT, "GetMasterVolumeLevelScalar", (["out"], POINTER(c_float), "pfLevel")),
                COMMETHOD([], HRESULT, "SetChannelVolumeLevel", (["in"], ctypes.c_uint, "nChannel"), (["in"], c_float, "fLevelDB"), (["in"], POINTER(GUID), "pguidEventContext")),
                COMMETHOD([], HRESULT, "SetChannelVolumeLevelScalar", (["in"], ctypes.c_uint, "nChannel"), (["in"], c_float, "fLevel"), (["in"], POINTER(GUID), "pguidEventContext")),
                COMMETHOD([], HRESULT, "GetChannelVolumeLevel", (["in"], ctypes.c_uint, "nChannel"), (["out"], POINTER(c_float), "pfLevelDB")),
                COMMETHOD([], HRESULT, "GetChannelVolumeLevelScalar", (["in"], ctypes.c_uint, "nChannel"), (["out"], POINTER(c_float), "pfLevel")),
                COMMETHOD([], HRESULT, "SetMute", (["in"], c_int, "bMute"), (["in"], POINTER(GUID), "pguidEventContext")),
                COMMETHOD([], HRESULT, "GetMute", (["out"], POINTER(c_int), "pbMute")),
            ]

        class _IMMDevice(comtypes.IUnknown):
            _iid_ = GUID("{D666063F-1587-4E43-81F1-B948E807363F}")
            _methods_ = [
                COMMETHOD([], HRESULT, "Activate", (["in"], POINTER(GUID), "iid"), (["in"], ctypes.c_uint, "dwClsCtx"), (["in"], ctypes.c_void_p, "pActivationParams"), (["out"], POINTER(POINTER(comtypes.IUnknown)), "ppInterface")),
            ]

        class _IMMDeviceEnumerator(comtypes.IUnknown):
            _iid_ = GUID("{A95664D2-9614-4F35-A746-DE8DB63617E6}")
            _methods_ = [
                COMMETHOD([], HRESULT, "EnumAudioEndpoints", (["in"], ctypes.c_uint, "dataFlow"), (["in"], ctypes.c_uint, "dwStateMask"), (["out"], POINTER(ctypes.c_void_p), "ppDevices")),
                COMMETHOD([], HRESULT, "GetDefaultAudioEndpoint", (["in"], ctypes.c_uint, "dataFlow"), (["in"], ctypes.c_uint, "role"), (["out"], POINTER(POINTER(_IMMDevice)), "ppEndpoint")),
            ]

        comtypes.CoInitialize()
        try:
            enum = comtypes.CoCreateInstance(
                GUID("{BCDE0395-E52F-467C-8E3D-C4579291692E}"), _IMMDeviceEnumerator, CLSCTX_ALL
            )
            dev = enum.GetDefaultAudioEndpoint(0, 1)
            ep = dev.Activate(ctypes.byref(_IAudioEndpointVolume._iid_), CLSCTX_ALL, None).QueryInterface(
                _IAudioEndpointVolume
            )
            prev = int(ep.GetMute())
            ep.SetMute(1 if mute else 0, None)
            return prev
        finally:
            comtypes.CoUninitialize()
    except Exception:
        return None


def _ensure_single_instance() -> object | None:
    mutex = ctypes.windll.kernel32.CreateMutexW(None, False, "Local\\GlassDesktopAssistantMutex")
    if ctypes.windll.kernel32.GetLastError() == 183:  # ERROR_ALREADY_EXISTS
        return None
    return mutex


def _lerp_hex(c1: tuple[int, int, int], c2: tuple[int, int, int], t: float) -> str:
    t = max(0.0, min(1.0, t))
    r = int(round(c1[0] + (c2[0] - c1[0]) * t))
    g = int(round(c1[1] + (c2[1] - c1[1]) * t))
    b = int(round(c1[2] + (c2[2] - c1[2]) * t))
    return f"#{r:02x}{g:02x}{b:02x}"


class VoiceSpeaker:
    def __init__(self) -> None:
        self._stop_event = threading.Event()
        self._speaking = False
        self._temp_dir = Path(tempfile.gettempdir()) / "siri_agy_helper"
        self._temp_dir.mkdir(parents=True, exist_ok=True)
        self._counter = 0

    @property
    def is_speaking(self) -> bool:
        return self._speaking

    def stop(self) -> None:
        self._stop_event.set()

    def speak(
        self,
        text: str,
        on_level: callable = None,
        on_progress: callable = None,
    ) -> None:
        cleaned = " ".join(text.split()).strip()
        if not cleaned:
            return

        self._stop_event.clear()
        self._speaking = True
        self._counter += 1
        mp3_path = self._temp_dir / f"tts_{self._counter % 4}.mp3"

        try:
            asyncio.run(edge_tts.Communicate(cleaned, VOICE_NAME, rate="+12%").save(str(mp3_path)))
            if self._stop_event.is_set():
                return
            self._play_mp3_blocking(mp3_path, on_level, on_progress)
        except Exception:
            if not self._stop_event.is_set():
                self._fallback_windows_tts(cleaned)
        finally:
            self._speaking = False
            if on_progress and not self._stop_event.is_set():
                on_progress(1.0)
            if on_level:
                on_level(0.0)

    def _play_mp3_blocking(
        self,
        mp3_path: Path,
        on_level: callable,
        on_progress: callable = None,
    ) -> None:
        alias = f"tts_{int(time.time() * 1000)}"
        _mci_send(f'open "{mp3_path}" type mpegvideo alias {alias}')
        try:
            _mci_send(f"set {alias} time format milliseconds")
            try:
                total_ms = int(_mci_send(f"status {alias} length").strip() or 0)
            except ValueError:
                total_ms = 0
            _mci_send(f"play {alias}")
            t0 = time.time()
            while not self._stop_event.is_set():
                mode = _mci_send(f"status {alias} mode").strip().lower()
                if mode != "playing":
                    break
                if on_progress and total_ms > 0:
                    try:
                        pos_ms = int(_mci_send(f"status {alias} position").strip() or 0)
                        on_progress(min(1.0, max(0.0, pos_ms / total_ms)))
                    except ValueError:
                        pass
                if on_level:
                    t = time.time() - t0
                    pulse = 0.35 + 0.35 * abs(math.sin(t * 7.2)) + 0.2 * abs(math.cos(t * 11.3))
                    on_level(min(1.0, pulse))
                time.sleep(0.04)
            if self._stop_event.is_set():
                _mci_send(f"stop {alias}")
        finally:
            _mci_send(f"close {alias}")

    def _fallback_windows_tts(self, text: str) -> None:
        safe = text.replace("'", "''")
        ps_cmd = (
            "Add-Type -AssemblyName System.Speech; "
            "$s = New-Object System.Speech.Synthesis.SpeechSynthesizer; "
            f"$s.Speak('{safe}')"
        )
        subprocess.run(
            ["powershell", "-NoProfile", "-Command", ps_cmd],
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            creationflags=subprocess.CREATE_NO_WINDOW,
            check=False,
        )


class _BLENDFUNCTION(ctypes.Structure):
    _fields_ = [
        ("BlendOp", ctypes.c_byte),
        ("BlendFlags", ctypes.c_byte),
        ("SourceConstantAlpha", ctypes.c_ubyte),
        ("AlphaFormat", ctypes.c_ubyte),
    ]


class _BITMAPINFOHEADER(ctypes.Structure):
    _fields_ = [
        ("biSize", wintypes.DWORD),
        ("biWidth", wintypes.LONG),
        ("biHeight", wintypes.LONG),
        ("biPlanes", wintypes.WORD),
        ("biBitCount", wintypes.WORD),
        ("biCompression", wintypes.DWORD),
        ("biSizeImage", wintypes.DWORD),
        ("biXPelsPerMeter", wintypes.LONG),
        ("biYPelsPerMeter", wintypes.LONG),
        ("biClrUsed", wintypes.DWORD),
        ("biClrImportant", wintypes.DWORD),
    ]


class DivineGoldenGlow:
    """Click-through per-pixel alpha golden holy-light gradient bleeding inward from screen edges."""

    def __init__(self, parent: tk.Tk, width: int, height: int) -> None:
        self.w = width
        self.h = height
        self.current_alpha = -1

        self.win = tk.Toplevel(parent)
        self.win.overrideredirect(True)
        self.win.geometry(f"{width}x{height}+0+0")
        self.win.attributes("-topmost", True)
        self.win.update_idletasks()

        self.hwnd = ctypes.windll.user32.GetParent(self.win.winfo_id()) or self.win.winfo_id()
        u32 = ctypes.windll.user32
        ex = u32.GetWindowLongPtrW(self.hwnd, -20)
        u32.SetWindowLongPtrW(
            self.hwnd, -20, ex | 0x00080000 | 0x00000020 | 0x08000000 | 0x00000080
        )
        u32.SetWindowDisplayAffinity(self.hwnd, 0x00000011)

        # Build soft inward golden gradient at 1/2 resolution, then upscale cleanly
        sw = max(2, width // 2)
        sh = max(2, height // 2)
        glow_depth = max(22.0, min(sw, sh) * 0.065)

        xs = np.arange(sw, dtype=np.float32)
        ys = np.arange(sh, dtype=np.float32)
        dx = np.minimum(xs, (sw - 1) - xs)[None, :]
        dy = np.minimum(ys, (sh - 1) - ys)[:, None]

        tx = np.clip(1.0 - dx / glow_depth, 0.0, 1.0)
        ty = np.clip(1.0 - dy / glow_depth, 0.0, 1.0)
        edge_t = 1.0 - (1.0 - tx) * (1.0 - ty)
        falloff = edge_t ** 2.8

        # Bright holy white-gold at the very edge -> warm radiant gold bleeding inward -> 0 at center
        alpha_f = np.clip(falloff * 235.0, 0.0, 255.0)
        r_f = np.full((sh, sw), 255.0, dtype=np.float32)
        g_f = np.broadcast_to(188.0 + 54.0 * (edge_t ** 3.0), (sh, sw))
        b_f = np.broadcast_to(42.0 + 138.0 * (edge_t ** 4.0), (sh, sw))

        self._half_rgba = np.empty((sh, sw, 4), dtype=np.uint8)
        self._half_rgba[..., 0] = r_f.astype(np.uint8)
        self._half_rgba[..., 1] = g_f.astype(np.uint8)
        self._half_rgba[..., 2] = b_f.astype(np.uint8)
        self._half_rgba[..., 3] = alpha_f.astype(np.uint8)
        self._half_alpha_f = alpha_f
        # Normalized progress [0..1] from bottom-right corner to top-left corner along both edges
        self._half_prog = (((sw - 1) - xs)[None, :] + ((sh - 1) - ys)[:, None]) / float(
            max(1, (sw - 1) + (sh - 1))
        )
        self._full_raw = self._rgba_to_premul_bgra_bytes(self._half_rgba)
        self._dot_raw = self._build_dot_bgra_bytes(width, height)
        self._mode = "none"  # "full" | "partial" | "dot" | "none"

        gdi32 = ctypes.windll.gdi32
        u32.GetDC.argtypes = [wintypes.HWND]
        u32.GetDC.restype = wintypes.HDC
        u32.ReleaseDC.argtypes = [wintypes.HWND, wintypes.HDC]
        u32.ReleaseDC.restype = ctypes.c_int
        gdi32.CreateCompatibleDC.argtypes = [wintypes.HDC]
        gdi32.CreateCompatibleDC.restype = wintypes.HDC
        gdi32.DeleteDC.argtypes = [wintypes.HDC]
        gdi32.DeleteDC.restype = wintypes.BOOL
        gdi32.CreateDIBSection.argtypes = [
            wintypes.HDC, ctypes.c_void_p, wintypes.UINT, ctypes.POINTER(ctypes.c_void_p), wintypes.HANDLE, wintypes.DWORD
        ]
        gdi32.CreateDIBSection.restype = wintypes.HBITMAP
        gdi32.SelectObject.argtypes = [wintypes.HDC, wintypes.HGDIOBJ]
        gdi32.SelectObject.restype = wintypes.HGDIOBJ
        gdi32.DeleteObject.argtypes = [wintypes.HGDIOBJ]
        gdi32.DeleteObject.restype = wintypes.BOOL
        u32.UpdateLayeredWindow.argtypes = [
            wintypes.HWND, wintypes.HDC, ctypes.POINTER(wintypes.POINT), ctypes.POINTER(wintypes.SIZE),
            wintypes.HDC, ctypes.POINTER(wintypes.POINT), wintypes.COLORREF, ctypes.c_void_p, wintypes.DWORD,
        ]
        u32.UpdateLayeredWindow.restype = wintypes.BOOL

        self._hdc_scr = u32.GetDC(None)
        self._hdc_mem = gdi32.CreateCompatibleDC(self._hdc_scr)
        bmi = _BITMAPINFOHEADER(
            ctypes.sizeof(_BITMAPINFOHEADER), width, -height, 1, 32, 0, 0, 0, 0, 0, 0
        )
        bits = ctypes.c_void_p()
        self._hbmp = gdi32.CreateDIBSection(
            self._hdc_mem, ctypes.byref(bmi), 0, ctypes.byref(bits), None, 0
        )
        self._bits = bits
        ctypes.memmove(self._bits, self._full_raw, len(self._full_raw))
        self._old_bmp = gdi32.SelectObject(self._hdc_mem, self._hbmp)
        self.set_intensity(0.0)

    def _rgba_to_premul_bgra_bytes(self, half_rgba: np.ndarray) -> bytes:
        img = Image.fromarray(half_rgba, mode="RGBA").resize(
            (self.w, self.h), Image.Resampling.BILINEAR
        )
        arr = np.array(img, dtype=np.uint16)
        a16 = arr[..., 3:4]
        bgra = np.empty((self.h, self.w, 4), dtype=np.uint8)
        bgra[..., 0] = (arr[..., 2:3] * a16 // 255).astype(np.uint8)[..., 0]
        bgra[..., 1] = (arr[..., 1:2] * a16 // 255).astype(np.uint8)[..., 0]
        bgra[..., 2] = (arr[..., 0:1] * a16 // 255).astype(np.uint8)[..., 0]
        bgra[..., 3] = arr[..., 3].astype(np.uint8)
        return bgra.tobytes()

    def _build_dot_bgra_bytes(self, width: int, height: int) -> bytes:
        """Pre-bake a full-screen premultiplied BGRA buffer with only the glowing holy-gold corner orb."""
        buf = np.zeros((height, width, 4), dtype=np.uint8)
        cx, cy = width - 22, height - 58
        rad = 22
        y0, y1 = max(0, cy - rad), min(height, cy + rad + 1)
        x0, x1 = max(0, cx - rad), min(width, cx + rad + 1)
        yy, xx = np.mgrid[y0:y1, x0:x1]
        dist = np.hypot(xx - cx, yy - cy).astype(np.float32)

        t = np.clip(1.0 - dist / float(rad), 0.0, 1.0)
        # Soft radiant halo + bright white-gold core
        halo_a = (t ** 2.6) * 210.0
        core_t = np.clip(1.0 - dist / 6.0, 0.0, 1.0)
        core_a = (core_t ** 1.4) * 255.0
        alpha = np.clip(np.maximum(halo_a, core_a), 0.0, 255.0)

        r = np.full_like(alpha, 255.0)
        g = np.clip(188.0 + 62.0 * (core_t ** 1.2), 0.0, 255.0)
        b = np.clip(40.0 + 165.0 * (core_t ** 1.4), 0.0, 255.0)

        buf[y0:y1, x0:x1, 0] = (b * alpha / 255.0).astype(np.uint8)
        buf[y0:y1, x0:x1, 1] = (g * alpha / 255.0).astype(np.uint8)
        buf[y0:y1, x0:x1, 2] = (r * alpha / 255.0).astype(np.uint8)
        buf[y0:y1, x0:x1, 3] = alpha.astype(np.uint8)
        return buf.tobytes()

    def set_wrap_progress(self, eased_t: float, intensity: float = 0.88) -> None:
        """Render the two symmetric holy-light gradient streams up to `eased_t` in [0, 1]."""
        feather = 0.12
        head = eased_t * (1.0 + feather)
        mask = np.clip((head - self._half_prog) / feather, 0.0, 1.0)
        partial = self._half_rgba.copy()
        partial[..., 3] = (self._half_alpha_f * mask).astype(np.uint8)
        raw_bytes = self._rgba_to_premul_bgra_bytes(partial)
        ctypes.memmove(self._bits, raw_bytes, len(raw_bytes))
        self._mode = "partial"
        self.current_alpha = -1
        self.set_intensity(intensity)

    def set_dot_intensity(self, intensity: float) -> None:
        if self._mode != "dot":
            ctypes.memmove(self._bits, self._dot_raw, len(self._dot_raw))
            self._mode = "dot"
            self.current_alpha = -1
        self.set_intensity(intensity)

    def set_full_intensity(self, intensity: float) -> None:
        if self._mode != "full":
            ctypes.memmove(self._bits, self._full_raw, len(self._full_raw))
            self._mode = "full"
            self.current_alpha = -1
        self.set_intensity(intensity)

    def set_intensity(self, intensity: float) -> None:
        alpha = max(0, min(255, int(round(intensity * 255))))
        if alpha == self.current_alpha:
            return
        self.current_alpha = alpha
        pt_dst = wintypes.POINT(0, 0)
        sz = wintypes.SIZE(self.w, self.h)
        pt_src = wintypes.POINT(0, 0)
        bf = _BLENDFUNCTION(0, 0, alpha, 1)
        ctypes.windll.user32.UpdateLayeredWindow(
            self.hwnd,
            self._hdc_scr,
            ctypes.byref(pt_dst),
            ctypes.byref(sz),
            self._hdc_mem,
            ctypes.byref(pt_src),
            0,
            ctypes.byref(bf),
            2,
        )

    def close(self) -> None:
        try:
            ctypes.windll.gdi32.SelectObject(self._hdc_mem, self._old_bmp)
            ctypes.windll.gdi32.DeleteObject(self._hbmp)
            ctypes.windll.gdi32.DeleteDC(self._hdc_mem)
            ctypes.windll.user32.ReleaseDC(0, self._hdc_scr)
        except Exception:
            pass


class GoldenOverlayApp(tk.Tk):
    """Click-through fullscreen holy-gold glow + 4-second top-left text overlay."""

    def __init__(self) -> None:
        super().__init__()
        self.brain = AntigravityBrain()
        self.speaker = VoiceSpeaker()
        self.recognizer = sr.Recognizer()

        self.state_mode = "idle"  # idle | listening | thinking | speaking
        self.vision_active = False
        self.audio_level = 0.0
        self.display_level = 0.0
        self.phase = 0.0

        self.voice_modes = ("manual", "wake", "auto")
        self.voice_mode_idx = 0
        self.screen_modes = ("auto", "always", "off")
        self.screen_mode_idx = 0

        self._stop_listen_event = threading.Event()
        self._cancel_event = threading.Event()
        self._busy_lock = threading.Lock()
        self._mic_lock = threading.Lock()
        self._ui_queue: queue.Queue = queue.Queue()
        self._manual_listen_pending = False
        self._interrupt_active = False
        self._active_goal = ""
        self._active_plan = ""
        self._f8_was_down = False
        self._last_f8_time = 0.0
        self._esc_was_down = False
        self._hwnd = 0
        self._last_external_hwnd: int | None = None
        self._toast_seq = 0
        self._pending_toast: tuple[str, str, int] | None = None
        self._tray_icon: pystray.Icon | None = None
        self._anim_mode = "idle"  # idle | wrap_in | active | unwrap_out
        self._anim_t = 0.0
        self._was_active = False

        self.camera_active = False
        self._cam_cap = None
        self._cam_frame_bgr = None
        self._cam_lock = threading.Lock()
        self._cam_photo = None
        self._cam_preview_w = 220
        self._cam_preview_h = 165
        self._paused_media_ids: list[str] = []

        self._setup_overlay()
        self._build_canvas()
        self._start_tray()

        self._show_toast("Ready", "Press F8 to talk · Right-click tray icon for Mic/Vision modes")
        self.after(30, self._drain_ui_queue)
        self.after(45, self._animate_glow)
        self.after(60, self._poll_hotkeys)

    def _setup_overlay(self) -> None:
        self.title(WINDOW_TITLE)
        self.screen_w = self.winfo_screenwidth()
        self.screen_h = self.winfo_screenheight()
        self.overrideredirect(True)
        self.geometry(f"{self.screen_w}x{self.screen_h}+0+0")
        self.configure(bg=TRANSPARENT_KEY)
        self.attributes("-transparentcolor", TRANSPARENT_KEY)
        self.attributes("-topmost", True)
        self.update_idletasks()

        self._hwnd = ctypes.windll.user32.GetParent(self.winfo_id()) or self.winfo_id()
        u32 = ctypes.windll.user32
        ex = u32.GetWindowLongPtrW(self._hwnd, -20)
        # Click-through + never steal focus + hidden from Alt+Tab + excluded from screenshots
        u32.SetWindowLongPtrW(
            self._hwnd, -20, ex | 0x00080000 | 0x00000020 | 0x08000000 | 0x00000080
        )
        u32.SetWindowDisplayAffinity(self._hwnd, 0x00000011)

    def _build_canvas(self) -> None:
        self.canvas = tk.Canvas(
            self,
            width=self.screen_w,
            height=self.screen_h,
            bg=TRANSPARENT_KEY,
            highlightthickness=0,
            bd=0,
        )
        self.canvas.pack(fill="both", expand=True)

        # Divine golden holy-light inward gradient overlay + glowing corner orb (per-pixel alpha)
        self.glow = DivineGoldenGlow(self, self.screen_w, self.screen_h)

        # Top-left floating text only (inset at x=70, y=110; adaptive contrast + 1px shadow)
        self._toast_title_shadow = self.canvas.create_text(
            71, 111,
            anchor="nw",
            text="",
            fill="#110f0c",
            font=("Segoe UI", 10, "bold"),
            state="hidden",
        )
        self._toast_body_shadow = self.canvas.create_text(
            71, 132,
            anchor="nw",
            text="",
            fill="#110f0c",
            font=("Segoe UI", 11, "bold"),
            width=480,
            state="hidden",
        )
        self._toast_title = self.canvas.create_text(
            70, 110,
            anchor="nw",
            text="",
            fill="#ffd966",
            font=("Segoe UI", 10, "bold"),
            state="hidden",
        )
        self._toast_body = self.canvas.create_text(
            70, 131,
            anchor="nw",
            text="",
            fill="#fff8eb",
            font=("Segoe UI", 11, "bold"),
            width=480,
            state="hidden",
        )

        # Small golden-framed camera preview + privacy indicator in bottom-right (hidden while camera is OFF)
        px = max(24, self.screen_w - self._cam_preview_w - 28)
        py = max(24, self.screen_h - self._cam_preview_h - 58)
        self._cam_outer_border = self.canvas.create_rectangle(
            px - 3, py - 3, px + self._cam_preview_w + 3, py + self._cam_preview_h + 3,
            fill="#14110b",
            outline="#ffd966",
            width=3,
            state="hidden",
        )
        self._cam_image_item = self.canvas.create_image(
            px, py, anchor="nw", state="hidden"
        )
        self._cam_inner_border = self.canvas.create_rectangle(
            px, py, px + self._cam_preview_w, py + self._cam_preview_h,
            outline="#fff2b2",
            width=1,
            state="hidden",
        )
        self._cam_badge_bg = self.canvas.create_rectangle(
            px + 8, py + 8, px + 118, py + 27,
            fill="#16120b",
            outline="#ffd966",
            width=1,
            state="hidden",
        )
        self._cam_badge_dot = self.canvas.create_oval(
            px + 14, py + 13, px + 22, py + 21,
            fill="#ffe680",
            outline="",
            state="hidden",
        )
        self._cam_badge_text = self.canvas.create_text(
            px + 28, py + 17,
            anchor="w",
            text="CAM WATCHING",
            fill="#ffd966",
            font=("Segoe UI", 8, "bold"),
            state="hidden",
        )
        self._cam_items = (
            self._cam_outer_border,
            self._cam_image_item,
            self._cam_inner_border,
            self._cam_badge_bg,
            self._cam_badge_dot,
            self._cam_badge_text,
        )
        self._cam_point_ring = self.canvas.create_oval(
            0, 0, 0, 0, outline="#ffd966", width=2, state="hidden"
        )
        self._cam_point_dot = self.canvas.create_oval(
            0, 0, 0, 0, fill="#fff6c7", outline="", state="hidden"
        )
        self._cam_point_items = (self._cam_point_ring, self._cam_point_dot)

    def _start_tray(self) -> None:
        img = Image.new("RGBA", (64, 64), (0, 0, 0, 0))
        d = ImageDraw.Draw(img)
        d.ellipse((6, 6, 58, 58), fill=(245, 184, 46, 255), outline=(255, 236, 158, 255), width=4)

        menu = pystray.Menu(
            pystray.MenuItem("Talk / Interrupt (F8)", lambda _i, _m: self._ui(self.toggle_listen)),
            pystray.MenuItem(
                lambda _i: f"Mic: {self._get_voice_mode().capitalize()}",
                lambda _i, _m: self._ui(self._cycle_voice_mode),
            ),
            pystray.MenuItem(
                lambda _i: f"Vision: {self._get_screen_mode().capitalize()}",
                lambda _i, _m: self._ui(self._cycle_screen_mode),
            ),
            pystray.MenuItem("Stop Current Task (Esc)", lambda _i, _m: self._ui(self._cancel_active)),
            pystray.MenuItem("Quit", lambda _i, _m: self._ui(self._on_close)),
        )
        self._tray_icon = pystray.Icon("glass_assistant", img, WINDOW_TITLE, menu)
        threading.Thread(target=self._tray_icon.run, daemon=True).start()

    def _ui(self, fn) -> None:
        self._ui_queue.put(fn)

    def _drain_ui_queue(self) -> None:
        for _ in range(32):
            try:
                fn = self._ui_queue.get_nowait()
            except queue.Empty:
                break
            try:
                fn()
            except Exception:
                pass
        self.after(30, self._drain_ui_queue)

    @staticmethod
    def _pick_toast_palette(luminance: float) -> tuple[str, str, str]:
        """Return (title_color, body_color, shadow_color) contrasting with background luminance."""
        if luminance >= 140.0:
            return ("#8a5a05", "#161412", "#f7f4ec")
        return ("#ffd966", "#fff8eb", "#110f0c")

    def _sample_top_left_bg(self) -> tuple[float, tuple[int, int, int]]:
        try:
            with mss.mss() as sct:
                mon = sct.monitors[1]
                shot = sct.grab(
                    {
                        "left": mon["left"] + 70,
                        "top": mon["top"] + 110,
                        "width": min(460, mon["width"] - 70),
                        "height": min(85, mon["height"] - 110),
                    }
                )
                arr = np.frombuffer(shot.bgra, dtype=np.uint8).reshape((shot.height, shot.width, 4))
                # BGRA -> perceived luminance + average RGB for fade target
                b = arr[::4, ::4, 0].astype(np.float32)
                g = arr[::4, ::4, 1].astype(np.float32)
                r = arr[::4, ::4, 2].astype(np.float32)
                lum = float(np.mean(0.299 * r + 0.587 * g + 0.114 * b))
                rgb = (int(np.mean(r)), int(np.mean(g)), int(np.mean(b)))
                return (lum, rgb)
        except Exception:
            return (40.0, (17, 15, 12))

    @staticmethod
    def _hex_to_rgb(h: str) -> tuple[int, int, int]:
        h = h.lstrip("#")
        return (int(h[0:2], 16), int(h[2:4], 16), int(h[4:6], 16))

    def _show_toast(self, title: str, body: str, duration_ms: int = TOAST_DURATION_MS) -> None:
        is_active = self.vision_active or self.state_mode in ("listening", "thinking", "speaking")
        if self._anim_mode in ("dot_fade_out", "wrap_in") or (is_active and self._anim_mode == "idle"):
            self._pending_toast = (title, body, duration_ms)
            return
        self._display_toast_now(title, body, duration_ms)

    def _display_toast_now(self, title: str, body: str, duration_ms: int = TOAST_DURATION_MS) -> None:
        self._toast_seq += 1
        seq = self._toast_seq

        lum, bg_rgb = self._sample_top_left_bg()
        title_col, body_col, shadow_col = self._pick_toast_palette(lum)
        self._toast_colors = (title_col, body_col, shadow_col, bg_rgb)

        for item, txt, col in (
            (self._toast_title_shadow, title, shadow_col),
            (self._toast_body_shadow, body, shadow_col),
            (self._toast_title, title, title_col),
            (self._toast_body, body, body_col),
        ):
            self.canvas.itemconfigure(item, text=txt, fill=col, state="normal")
            self.canvas.tag_raise(item)

        if duration_ms > 0:
            self.after(duration_ms, lambda s=seq: self._start_toast_fade(s))

    def _update_toast_body(self, body: str) -> None:
        if self._pending_toast is not None:
            title, _, dur = self._pending_toast
            self._pending_toast = (title, body, dur)
            return
        self.canvas.itemconfigure(self._toast_body_shadow, text=body, state="normal")
        self.canvas.itemconfigure(self._toast_body, text=body, state="normal")

    def _schedule_toast_fade(self, delay_ms: int = 2500) -> None:
        if self._pending_toast is not None:
            title, body, _ = self._pending_toast
            self._pending_toast = (title, body, delay_ms)
            return
        seq = self._toast_seq
        self.after(delay_ms, lambda s=seq: self._start_toast_fade(s))

    def _start_toast_fade(self, seq: int) -> None:
        if seq != self._toast_seq:
            return
        self._step_toast_fade(seq, 0)

    def _step_toast_fade(self, seq: int, step: int) -> None:
        if seq != self._toast_seq:
            return
        steps = 10
        if step >= steps:
            self._hide_toast_if_current(seq)
            return
        t = (step + 1) / steps
        title_col, body_col, shadow_col, bg_rgb = getattr(
            self, "_toast_colors", ("#ffd966", "#fff8eb", "#110f0c", (17, 15, 12))
        )
        for item, hex_col in (
            (self._toast_title_shadow, shadow_col),
            (self._toast_body_shadow, shadow_col),
            (self._toast_title, title_col),
            (self._toast_body, body_col),
        ):
            self.canvas.itemconfigure(
                item, fill=_lerp_hex(self._hex_to_rgb(hex_col), bg_rgb, t)
            )
        self.after(40, lambda s=seq, n=step + 1: self._step_toast_fade(s, n))

    def _hide_toast_if_current(self, seq: int) -> None:
        if seq == self._toast_seq:
            for item in (
                self._toast_title_shadow,
                self._toast_body_shadow,
                self._toast_title,
                self._toast_body,
            ):
                self.canvas.itemconfigure(item, state="hidden")

    def _set_status(self, mode: str, label: str = "") -> None:
        self.state_mode = mode
        if label and mode in ("listening", "thinking"):
            self._show_toast("Glass Assistant", label)

    @staticmethod
    def _ease_in_out(t: float) -> float:
        t = max(0.0, min(1.0, t))
        return t * t * t * (t * (t * 6.0 - 15.0) + 10.0)

    def _animate_glow(self) -> None:
        self.phase += 0.09
        target = self.audio_level
        if target > self.display_level:
            self.display_level += (target - self.display_level) * 0.45
        else:
            self.display_level += (target - self.display_level) * 0.18

        is_active = self.vision_active or self.state_mode in ("listening", "thinking", "speaking")
        if is_active and not self._was_active:
            if self._anim_mode == "idle":
                self._anim_mode = "dot_fade_out"
                self._anim_t = 1.0
            elif self._anim_mode in ("dot_fade_in", "unwrap_out"):
                self._anim_mode = "wrap_in"
        elif not is_active and self._was_active:
            if self.camera_active:
                self._stop_camera()
            self._resume_media_on_orb()
            if self._anim_mode == "dot_fade_out":
                self._anim_mode = "dot_fade_in"
            else:
                self._anim_mode = "unwrap_out"
                self._anim_t = max(0.0, self._anim_t)
        if not is_active and self.camera_active:
            self._stop_camera()
        self._was_active = is_active

        if self._anim_mode == "dot_fade_out":
            self._anim_t = max(0.0, self._anim_t - 0.14)
            self.glow.set_dot_intensity(self._anim_t * 0.9)
            if self._anim_t <= 0.01:
                self.glow.set_dot_intensity(0.0)
                self._anim_mode = "wrap_in"
                self._anim_t = 0.0

        elif self._anim_mode == "wrap_in":
            self._anim_t = min(1.0, self._anim_t + 0.034)
            eased = self._ease_in_out(self._anim_t)
            self.glow.set_wrap_progress(eased, intensity=0.88)
            if self._anim_t >= 1.0:
                self._anim_mode = "active"
                self.glow.set_full_intensity(0.72)
                if self._pending_toast is not None:
                    title, body, dur = self._pending_toast
                    self._pending_toast = None
                    self._display_toast_now(title, body, dur)

        elif self._anim_mode == "active":
            if self.state_mode == "speaking":
                intensity = min(1.0, 0.22 + 0.78 * self.display_level)
            elif self.state_mode == "listening":
                intensity = 0.72 + 0.28 * min(1.0, self.display_level)
            else:
                intensity = 0.45 + 0.35 * (0.5 + 0.5 * math.sin(self.phase))
            self.glow.set_full_intensity(intensity)

        elif self._anim_mode == "unwrap_out":
            self._anim_t = max(0.0, self._anim_t - 0.034)
            eased = self._ease_in_out(self._anim_t)
            if self._anim_t > 0.01:
                self.glow.set_wrap_progress(eased, intensity=0.85)
            else:
                self.glow.set_dot_intensity(0.0)
                self._anim_mode = "dot_fade_in"
                self._anim_t = 0.0

        elif self._anim_mode == "dot_fade_in":
            self._anim_t = min(1.0, self._anim_t + 0.12)
            self.glow.set_dot_intensity(self._anim_t * 0.75)
            if self._anim_t >= 1.0:
                self._anim_mode = "idle"

        else:  # idle — always-on gentle holy-gold glowing breathing orb in bottom-right corner
            breath = 0.5 + 0.5 * math.sin(self.phase * 0.65)
            self.glow.set_dot_intensity(0.28 + 0.62 * breath)

        self.after(28, self._animate_glow)

    def _poll_hotkeys(self) -> None:
        u32 = ctypes.windll.user32
        fg = u32.GetForegroundWindow()
        if fg and fg != self._hwnd:
            self._last_external_hwnd = fg

        f8_down = bool(u32.GetAsyncKeyState(VK_F8) & 0x8000)
        if f8_down and not self._f8_was_down:
            self.toggle_listen()
        self._f8_was_down = f8_down

        esc_down = bool(u32.GetAsyncKeyState(VK_ESCAPE) & 0x8000)
        if esc_down and not self._esc_was_down and self.state_mode != "idle":
            self._cancel_active()
        self._esc_was_down = esc_down

        self.after(60, self._poll_hotkeys)

    def _cancel_active(self) -> None:
        _log_event(f"conversation_end: reason=esc_cancel prev_state={self.state_mode}")
        self._interrupt_active = False
        self._cancel_event.set()
        release_all_holds()
        self.brain.clear_goal()
        self._active_goal = ""
        self._active_plan = ""
        self.vision_active = False
        if self.speaker.is_speaking:
            self.speaker.stop()
        if self.state_mode == "listening":
            self._stop_listen_event.set()
        self.state_mode = "idle"
        self._show_toast("Stopped", "Cancelled current task.")

    def _start_camera(self) -> bool:
        with self._cam_lock:
            if self.camera_active and self._cam_cap is not None and self._cam_cap.isOpened():
                self._ui(self._show_camera_preview)
                return True
            cap = cv2.VideoCapture(0, cv2.CAP_DSHOW)
            if not cap.isOpened():
                cap.release()
                cap = cv2.VideoCapture(0)
            if not cap.isOpened():
                cap.release()
                return False
            cap.set(cv2.CAP_PROP_FRAME_WIDTH, 1280)
            cap.set(cv2.CAP_PROP_FRAME_HEIGHT, 720)
            ok, frame = cap.read()
            if not ok or frame is None:
                cap.release()
                return False
            self._cam_cap = cap
            self._cam_frame_bgr = frame
            self.camera_active = True

        threading.Thread(target=self._camera_reader_loop, daemon=True).start()
        self._ui(self._show_camera_preview)
        return True

    def _camera_reader_loop(self) -> None:
        while self.camera_active:
            cap = self._cam_cap
            if cap is None:
                break
            ok, frame = cap.read()
            if ok and frame is not None:
                with self._cam_lock:
                    self._cam_frame_bgr = frame
            time.sleep(0.04)

    def _stop_camera(self) -> None:
        with self._cam_lock:
            self.camera_active = False
            cap = self._cam_cap
            self._cam_cap = None
            self._cam_frame_bgr = None
        if cap is not None:
            try:
                cap.release()
            except Exception:
                pass
        self._ui(self._hide_camera_preview)

    def _capture_camera_frame(self, dest_path: Path) -> bool:
        with self._cam_lock:
            if not self.camera_active or self._cam_frame_bgr is None:
                return False
            frame = self._cam_frame_bgr.copy()
        rgb = cv2.cvtColor(frame, cv2.COLOR_BGR2RGB)
        img = Image.fromarray(rgb)
        max_w = 1024
        if img.width > max_w:
            new_h = int(img.height * (max_w / img.width))
            img = img.resize((max_w, new_h), Image.Resampling.BILINEAR)
        img.save(dest_path, format="JPEG", quality=85)
        return True

    def _show_camera_preview(self) -> None:
        for item in self._cam_items:
            self.canvas.itemconfigure(item, state="normal")
            self.canvas.tag_raise(item)
        self._update_camera_preview()

    def _hide_camera_preview(self) -> None:
        for item in self._cam_items + self._cam_point_items:
            self.canvas.itemconfigure(item, state="hidden")
        self._cam_photo = None

    def _set_camera_point_marker(self, x_1000: int, y_1000: int) -> None:
        if (
            not self.camera_active
            or x_1000 < 0
            or y_1000 < 0
            or x_1000 > 1000
            or y_1000 > 1000
        ):
            for item in self._cam_point_items:
                self.canvas.itemconfigure(item, state="hidden")
            return
        px = max(24, self.screen_w - self._cam_preview_w - 28)
        py = max(24, self.screen_h - self._cam_preview_h - 58)
        mx = px + (x_1000 / 1000.0) * self._cam_preview_w
        my = py + (y_1000 / 1000.0) * self._cam_preview_h
        self.canvas.coords(self._cam_point_ring, mx - 8, my - 8, mx + 8, my + 8)
        self.canvas.coords(self._cam_point_dot, mx - 3, my - 3, mx + 3, my + 3)
        for item in self._cam_point_items:
            self.canvas.itemconfigure(item, state="normal")
            self.canvas.tag_raise(item)

    def _update_camera_preview(self) -> None:
        if not self.camera_active:
            return
        with self._cam_lock:
            frame = None if self._cam_frame_bgr is None else self._cam_frame_bgr.copy()
        if frame is not None:
            rgb = cv2.cvtColor(frame, cv2.COLOR_BGR2RGB)
            img = Image.fromarray(rgb).resize(
                (self._cam_preview_w, self._cam_preview_h), Image.Resampling.BILINEAR
            )
            self._cam_photo = ImageTk.PhotoImage(img)
            self.canvas.itemconfigure(self._cam_image_item, image=self._cam_photo)

        pulse = 0.5 + 0.5 * math.sin(self.phase * 1.4)
        dot_col = _lerp_hex((168, 122, 20), (255, 240, 145), pulse)
        self.canvas.itemconfigure(self._cam_badge_dot, fill=dot_col)
        self.after(60, self._update_camera_preview)

    def _resume_media_on_orb(self) -> None:
        ids = self._paused_media_ids
        if not ids:
            return
        self._paused_media_ids = []
        _log_event(f"media_resuming: apps={ids!r}")
        threading.Thread(target=_gsmtc_resume_sessions, args=(ids,), daemon=True).start()

    def _on_close(self) -> None:
        self.voice_mode_idx = 0
        self._cancel_event.set()
        release_all_holds()
        self._stop_listen_event.set()
        self._stop_camera()
        self._resume_media_on_orb()
        self.speaker.stop()
        self.brain.close()
        if self._tray_icon is not None:
            try:
                self._tray_icon.stop()
            except Exception:
                pass
        self.glow.close()
        self.destroy()

    def _cycle_screen_mode(self) -> None:
        self.screen_mode_idx = (self.screen_mode_idx + 1) % len(self.screen_modes)
        mode = self.screen_modes[self.screen_mode_idx]
        self._show_toast("Vision Mode", f"Vision set to {mode.upper()}")

    def _get_screen_mode(self) -> str:
        return self.screen_modes[self.screen_mode_idx]

    def _get_voice_mode(self) -> str:
        return self.voice_modes[self.voice_mode_idx]

    def _cycle_voice_mode(self) -> None:
        was_handsfree = self._get_voice_mode() != "manual"
        self.voice_mode_idx = (self.voice_mode_idx + 1) % len(self.voice_modes)
        mode = self._get_voice_mode()
        if mode != "manual" and not was_handsfree:
            threading.Thread(target=self._handsfree_loop, daemon=True).start()
        elif mode == "manual":
            self._stop_listen_event.set()
        self._show_toast("Mic Mode", f"Mic set to {mode.upper()}")

    def _handsfree_loop(self) -> None:
        was_speaking = False
        while self._get_voice_mode() != "manual":
            if self.speaker.is_speaking:
                was_speaking = True
                time.sleep(0.15)
                continue
            if was_speaking:
                was_speaking = False
                time.sleep(0.35)
                continue

            if self._manual_listen_pending or self.state_mode == "listening" or self._mic_lock.locked():
                time.sleep(0.15)
                continue

            with self._mic_lock:
                if self._manual_listen_pending or self.speaker.is_speaking or self._get_voice_mode() == "manual":
                    continue
                text = self._record_and_transcribe(max_wait_seconds=3.5, quiet_fail=True)

            mode = self._get_voice_mode()
            if not text or mode == "manual" or self._manual_listen_pending or self.speaker.is_speaking:
                continue

            if mode == "auto":
                prev_goal, prev_plan = self._pause_for_interrupt()
                self._handle_interrupted_or_new_input(text, prev_goal, prev_plan)
                continue

            lowered = text.lower().strip()
            matched_wake = next((w for w in WAKE_WORDS if w in lowered), None)
            if matched_wake is None:
                continue

            idx = lowered.find(matched_wake) + len(matched_wake)
            remainder = text[idx:].strip(" ,.!?-")
            if remainder:
                prev_goal, prev_plan = self._pause_for_interrupt()
                self._handle_interrupted_or_new_input(remainder, prev_goal, prev_plan)
            else:
                self._ui(self.toggle_listen)

    def _pause_for_interrupt(self) -> tuple[str, str]:
        was_working = self._busy_lock.locked() or self.state_mode == "thinking"
        prev_goal = (self._active_goal or self.brain.unfinished_goal) if was_working else self.brain.unfinished_goal
        prev_plan = (self._active_plan or self.brain.unfinished_plan) if was_working else self.brain.unfinished_plan
        if was_working or self.speaker.is_speaking:
            self._interrupt_active = True
            self._cancel_event.set()
            release_all_holds()
            self.speaker.stop()
        return prev_goal, prev_plan

    def _finish_stop_command(self, user_text: str) -> None:
        _log_event(f"conversation_end: reason=stop_command text={user_text!r}")
        self._interrupt_active = False
        self._cancel_event.set()
        release_all_holds()
        self.speaker.stop()
        self.brain.clear_goal()
        self._active_goal = ""
        self._active_plan = ""
        self.vision_active = False
        self.state_mode = "idle"
        self._show_toast(user_text, "Stopped.")

    def _handle_interrupted_or_new_input(self, user_text: str, prev_goal: str, prev_plan: str) -> None:
        if _is_stop_command(user_text):
            self._finish_stop_command(user_text)
            return
        threading.Thread(
            target=self._process_command,
            args=(user_text, prev_goal, prev_plan),
            daemon=True,
        ).start()

    def toggle_listen(self) -> None:
        now = time.monotonic()
        if now - self._last_f8_time < 0.40:
            _log_event(f"f8_debounced: dt={now - self._last_f8_time:.3f}s state={self.state_mode}")
            return
        self._last_f8_time = now
        release_all_holds()
        if self.state_mode == "listening":
            _log_event("f8_pressed: stopping active listen")
            self._stop_listen_event.set()
            return

        _log_event(f"f8_pressed: starting listen from state={self.state_mode}")
        prev_goal, prev_plan = self._pause_for_interrupt()
        self._manual_listen_pending = True
        self._stop_listen_event.set()
        self.state_mode = "listening"
        threading.Thread(
            target=self._active_listen_and_handle,
            args=(prev_goal, prev_plan),
            daemon=True,
        ).start()

    def _record_and_transcribe(self, max_wait_seconds: float = 10.0, quiet_fail: bool = False) -> str:
        self._stop_listen_event.clear()
        chunks: list[np.ndarray] = []
        speech_started = False
        silence_chunks = 0
        waited_chunks = 0
        max_wait_chunks = int(max_wait_seconds * 10)
        max_total_chunks = 160
        end_reason = "max_chunks"
        ambient = 120.0
        threshold = 240.0

        try:
            with sd.InputStream(
                samplerate=SAMPLE_RATE,
                channels=1,
                dtype="int16",
                blocksize=BLOCK_SIZE,
            ) as stream:
                # Discard first block so mechanical F8 key click does not skew ambient noise
                stream.read(BLOCK_SIZE)
                ambient_vals = []
                for _ in range(2):
                    data, _ = stream.read(BLOCK_SIZE)
                    rms = float(np.sqrt(np.mean(data.astype(np.float32) ** 2)))
                    ambient_vals.append(rms)
                ambient = max(120.0, min(ambient_vals))
                threshold = max(240.0, min(900.0, ambient * 2.1))

                while len(chunks) < max_total_chunks:
                    if self._stop_listen_event.is_set():
                        end_reason = "stopped_by_event"
                        break
                    data, _ = stream.read(BLOCK_SIZE)
                    rms = float(np.sqrt(np.mean(data.astype(np.float32) ** 2)))
                    self.audio_level = min(1.0, max(0.0, (rms - ambient * 0.6) / 1800.0))

                    if not speech_started:
                        if rms > threshold:
                            speech_started = True
                            chunks.append(data.copy())
                            silence_chunks = 0
                        else:
                            chunks.append(data.copy())
                            if len(chunks) > 2:
                                chunks.pop(0)
                            waited_chunks += 1
                            if waited_chunks >= max_wait_chunks:
                                end_reason = "silence_timeout"
                                break
                    else:
                        chunks.append(data.copy())
                        if rms < threshold * 0.78:
                            silence_chunks += 1
                            if silence_chunks >= 7:
                                end_reason = "speech_end"
                                break
                        else:
                            silence_chunks = 0
        except Exception as exc:
            self.audio_level = 0.0
            _log_event(f"record_end: reason=mic_error err={exc!r}")
            if not quiet_fail:
                self._ui(lambda: self._show_toast("Microphone Error", str(exc)))
            return ""

        self.audio_level = 0.0
        if not speech_started or len(chunks) < 3:
            _log_event(
                f"record_end: reason={end_reason} speech_started={speech_started} "
                f"waited_s={waited_chunks / 10:.1f} chunks={len(chunks)} ambient={ambient:.0f} thr={threshold:.0f}"
            )
            return ""

        raw_bytes = np.concatenate(chunks, axis=0).tobytes()
        audio_data = sr.AudioData(raw_bytes, SAMPLE_RATE, 2)
        try:
            text = self.recognizer.recognize_google(audio_data).strip()
            _log_event(
                f"record_end: reason={end_reason} speech_started=True chunks={len(chunks)} "
                f"ambient={ambient:.0f} thr={threshold:.0f} text={text!r}"
            )
            return text
        except sr.UnknownValueError:
            _log_event(
                f"record_end: reason=unknown_value chunks={len(chunks)} ambient={ambient:.0f} thr={threshold:.0f}"
            )
            return ""
        except sr.RequestError as exc:
            _log_event(f"record_end: reason=request_error err={exc!r}")
            if not quiet_fail:
                self._ui(lambda: self._show_toast("Speech Error", str(exc)))
            return ""

    def _active_listen_and_handle(
        self,
        prev_goal: str = "",
        prev_plan: str = "",
        follow_up: bool = False,
    ) -> None:
        user_text = ""
        prev_mute = None
        try:
            with self._mic_lock:
                self._manual_listen_pending = False
                listen_lbl = 'Listening… (add or say "stop")' if prev_goal else "Listening…"
                if not follow_up:
                    self._ui(lambda: self._set_status("listening", listen_lbl))
                else:
                    self.state_mode = "listening"
                wait_s = 9.0 if follow_up else 10.0
                if not follow_up:
                    paused = _gsmtc_pause_playing()
                    if paused is None:
                        prev_mute = _mute_system_output(True)
                        if prev_mute == 0:
                            time.sleep(0.08)
                        _log_event(f"media_pause_fallback_mute: muted={prev_mute == 0}")
                    elif paused:
                        for aid in paused:
                            if aid not in self._paused_media_ids:
                                self._paused_media_ids.append(aid)
                        time.sleep(0.08)
                        _log_event(f"media_paused: apps={paused!r}")
                _log_event(f"listen_start: follow_up={follow_up} wait_s={wait_s} muted_bg={prev_mute == 0}")
                deadline = time.monotonic() + wait_s
                while True:
                    remaining = deadline - time.monotonic()
                    if remaining < 1.5:
                        break
                    user_text = self._record_and_transcribe(max_wait_seconds=remaining, quiet_fail=follow_up)
                    if user_text or self._stop_listen_event.is_set() or self._cancel_event.is_set():
                        break
        finally:
            if prev_mute == 0:
                _mute_system_output(False)
            self._manual_listen_pending = False

        if not user_text:
            _log_event(f"conversation_end: reason=empty_or_silence follow_up={follow_up}")
            self._interrupt_active = False
            self.state_mode = "idle"
            if prev_goal:
                self.brain.unfinished_goal = prev_goal
                self.brain.unfinished_plan = prev_plan
                self._ui(
                    lambda: self._show_toast(
                        "Paused", "Press F8 to add instructions, say 'continue', or say 'stop'."
                    )
                )
            return

        if _is_stop_command(user_text):
            if follow_up:
                _log_event(f"conversation_end: reason=stop_command_followup text={user_text!r}")
                self._interrupt_active = False
                self.brain.clear_goal()
                self._active_goal = ""
                self._active_plan = ""
                self.state_mode = "idle"
            else:
                self._finish_stop_command(user_text)
            return

        self._process_command(user_text, prev_goal, prev_plan)

    def _process_command(self, user_text: str, prev_goal: str = "", prev_plan: str = "") -> None:
        if not self._busy_lock.acquire(timeout=15.0):
            return
        try:
            self._interrupt_active = False
            self._execute_brain_and_speak(user_text, prev_goal=prev_goal, prev_plan=prev_plan)
        finally:
            self._busy_lock.release()

    def _on_screen_capture_start(self) -> None:
        self.vision_active = True

    def _execute_brain_and_speak(
        self,
        user_text: str,
        prev_goal: str = "",
        prev_plan: str = "",
    ) -> None:
        self._cancel_event.clear()
        release_all_holds()
        if self._last_external_hwnd:
            focus_hwnd(self._last_external_hwnd)

        running_goal = f"{prev_goal} (Updated: {user_text})" if prev_goal else user_text
        self._active_goal = running_goal
        self._active_plan = prev_plan

        if not prev_goal:
            cleaned_user = " ".join(user_text.strip().lower().strip(".,!?-").split())
            if cleaned_user in _CAMERA_ON_PHRASES:
                ok = self._start_camera()
                msg = (
                    "Camera is on. Show me what you'd like me to look at."
                    if ok
                    else "I couldn't open the camera."
                )
                self._speak_reply(user_text, msg, [], expect_reply=ok, user_text=user_text)
                return
            if cleaned_user in _CAMERA_OFF_PHRASES:
                self._stop_camera()
                self._speak_reply(user_text, "Camera is off.", [], expect_reply=False, end_conversation=True, user_text=user_text)
                return

            instant = _match_instant_command(user_text)
            if instant is not None:
                inst_reply, inst_actions = instant
                if self._last_external_hwnd:
                    focus_hwnd(self._last_external_hwnd)
                run_actions(inst_actions, cancel_event=self._cancel_event)
                self._ui(lambda: self._show_toast(user_text, inst_reply))
                self.state_mode = "idle"
                return

        all_action_logs: list[str] = []
        last_actions: list[dict] = []
        last_step_summary = ""
        active_plan = prev_plan
        reply = "Done."
        expect_reply = False
        end_conversation = False

        try:
            for step_idx in range(1, MAX_AGENT_STEPS + 1):
                if self._cancel_event.is_set():
                    release_all_holds()
                    return

                status_txt = "Thinking…" if step_idx == 1 else f"Step {step_idx} · Working…"
                self._ui(lambda s=status_txt, g=running_goal: self._show_toast(g, s))
                self.state_mode = "thinking"

                screen_mode = self._get_screen_mode()
                if step_idx == 1 and not self.camera_active and not prev_goal and _needs_camera_view(user_text):
                    self._start_camera()
                cam_saver = self._capture_camera_frame if self.camera_active else None
                if step_idx == 1:
                    result = self.brain.ask(
                        user_text,
                        screen_mode=screen_mode,
                        before_capture=self._on_screen_capture_start,
                        prev_goal=prev_goal,
                        prev_plan=prev_plan,
                        force_screen=False,
                        camera_frame_saver=cam_saver,
                    )
                    if cam_saver is None and result.get("camera_on") and _is_visual_question(user_text):
                        if self._start_camera():
                            result = self.brain.ask(
                                user_text,
                                screen_mode=screen_mode,
                                before_capture=self._on_screen_capture_start,
                                prev_goal=prev_goal,
                                prev_plan=prev_plan,
                                force_screen=False,
                                camera_frame_saver=self._capture_camera_frame,
                            )
                    running_goal = result.get("effective_goal") or running_goal
                    self._active_goal = running_goal
                else:
                    result = self.brain.ask(
                        running_goal,
                        screen_mode=screen_mode,
                        before_capture=self._on_screen_capture_start,
                        last_step_summary=last_step_summary,
                        active_plan=active_plan,
                        force_screen=(screen_mode != "off"),
                        camera_frame_saver=cam_saver,
                    )

                reply = result["reply"]
                actions = result["actions"]
                if actions:
                    last_actions = actions
                expect_reply = bool(result.get("expect_reply", False))
                end_conversation = bool(result.get("end_conversation", False))
                if self.camera_active:
                    px_1000 = int(result.get("point_x_1000", -1))
                    py_1000 = int(result.get("point_y_1000", -1))
                    self._ui(lambda x=px_1000, y=py_1000: self._set_camera_point_marker(x, y))
                if result.get("camera_off"):
                    self._stop_camera()
                elif result.get("camera_on"):
                    self._start_camera()
                elif step_idx == 1:
                    backup_cam = _match_camera_command(user_text)
                    if backup_cam == "off":
                        self._stop_camera()
                    elif backup_cam == "on":
                        self._start_camera()
                active_plan = result.get("goal_plan", "") or active_plan
                self._active_plan = active_plan
                is_done = result.get("done", True)
                if result.get("used_screen"):
                    self.vision_active = True

                if self._cancel_event.is_set():
                    release_all_holds()
                    return

                step_logs: list[str] = []
                opened_menu = False
                if actions:
                    opened_menu = any(
                        (a.get("type") or "").lower() in ("open", "click", "drag")
                        or (
                            (a.get("type") or "").lower() == "keys"
                            and str(a.get("keys", "")).lower() in ("e", "esc", "escape")
                        )
                        for a in actions
                    )
                    if self._last_external_hwnd:
                        focus_hwnd(self._last_external_hwnd)
                    try:
                        step_logs = run_actions(actions, cancel_event=self._cancel_event)
                    except Exception as exc:
                        step_logs = [f"Action error: {exc}"]
                        is_done = True

                if self._cancel_event.is_set():
                    release_all_holds()
                    return

                all_action_logs.extend(step_logs)
                self._ui(lambda g=running_goal, r=reply: self._show_toast(g, r))

                if is_done or not actions:
                    self._active_goal = ""
                    self._active_plan = ""
                    break

                summary = ", ".join(step_logs) if step_logs else "executed"
                last_step_summary = f"{reply} ({summary})"

                settle_ticks = 5 if opened_menu else 1
                for _ in range(settle_ticks):
                    if self._cancel_event.is_set():
                        release_all_holds()
                        return
                    time.sleep(0.1)
        finally:
            self.vision_active = False

        if self._cancel_event.is_set() or self._interrupt_active:
            self.state_mode = "idle"
            return

        self._speak_reply(
            running_goal,
            reply,
            last_actions,
            expect_reply,
            end_conversation=end_conversation,
            user_text=user_text,
        )

    def _speak_reply(
        self,
        running_goal: str,
        reply: str,
        last_actions: list[dict],
        expect_reply: bool,
        end_conversation: bool = False,
        user_text: str = "",
    ) -> None:
        words = reply.split()
        first_chunk = words[0] if words else reply
        self._ui(lambda g=running_goal, b=first_chunk: self._show_toast(g, b, duration_ms=0))
        self.state_mode = "speaking"

        def _speak_async() -> None:
            last_count = 1 if words else 0

            def _set_lvl(val: float) -> None:
                self.audio_level = val

            def _on_progress(progress: float) -> None:
                nonlocal last_count
                if not words:
                    return
                count = max(1, min(len(words), int(math.ceil(progress * len(words)))))
                if count > last_count:
                    last_count = count
                    chunk = " ".join(words[:count])
                    self._ui(lambda c=chunk: self._update_toast_body(c))

            self.speaker.speak(reply, on_level=_set_lvl, on_progress=_on_progress)
            if words:
                self._ui(lambda r=reply: self._update_toast_body(r))
            self._ui(lambda: self._schedule_toast_fade(2500))
            if self._interrupt_active or self._cancel_event.is_set():
                return

            if _should_continue_conversation(
                reply,
                last_actions,
                expect_reply,
                user_text=user_text,
                end_conversation=end_conversation,
            ):
                self.state_mode = "listening"
                time.sleep(0.25)
                if not self._interrupt_active and not self._cancel_event.is_set():
                    self._active_listen_and_handle(follow_up=True)
            elif self.state_mode == "speaking":
                _log_event(
                    f"conversation_end: reason=reply_finished end_flag={end_conversation} "
                    f"expect_reply={expect_reply} user={user_text!r}"
                )
                self.vision_active = False
                self.state_mode = "idle"

        if not self._cancel_event.is_set():
            threading.Thread(target=_speak_async, daemon=True).start()
        elif not self._interrupt_active and self.state_mode != "listening":
            self.state_mode = "idle"


def main() -> None:
    enable_dpi_awareness()
    mutex = _ensure_single_instance()
    if mutex is None:
        sys.exit(0)
    app = GoldenOverlayApp()
    app.mainloop()


if __name__ == "__main__":
    main()
