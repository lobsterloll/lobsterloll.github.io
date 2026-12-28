import asyncio
import base64
import ctypes
import ctypes.wintypes as wintypes
import importlib.util
import json
import math
import os
import py_compile
import queue
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from datetime import datetime
from pathlib import Path
import tkinter as tk
from tkinter import filedialog
import winreg

import cv2
import edge_tts
import mss
import numpy as np
import pystray
import sounddevice as sd
import speech_recognition as sr
from PIL import Image, ImageDraw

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
APP_DIR = Path(__file__).resolve().parent
DEFAULT_APP_DIR = Path(os.environ.get("GLASS_DEFAULT_DIR") or APP_DIR)
_REG_SUBKEY = r"Software\GlassAssistant"


def _get_user_data_dir() -> Path | None:
    env_dir = os.environ.get("GLASS_USER_DIR", "").strip()
    if env_dir:
        return Path(env_dir)
    try:
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, _REG_SUBKEY) as key:
            val, _ = winreg.QueryValueEx(key, "DataDir")
            if val and str(val).strip():
                return Path(str(val).strip())
    except OSError:
        pass
    return None


def _set_user_data_dir(path: Path | None) -> None:
    if os.environ.get("GLASS_USER_DIR") is not None and path is not None:
        os.environ["GLASS_USER_DIR"] = str(path)
        return
    if path is None:
        os.environ.pop("GLASS_USER_DIR", None)
        try:
            with winreg.OpenKey(winreg.HKEY_CURRENT_USER, _REG_SUBKEY, 0, winreg.KEY_SET_VALUE) as key:
                winreg.DeleteValue(key, "DataDir")
        except OSError:
            pass
        return
    with winreg.CreateKey(winreg.HKEY_CURRENT_USER, _REG_SUBKEY) as key:
        winreg.SetValueEx(key, "DataDir", 0, winreg.REG_SZ, str(path))


def _data_paths(base: Path | None = None) -> tuple[Path | None, Path | None, Path | None, Path | None, Path | None]:
    d = base if base is not None else _get_user_data_dir()
    if d is None:
        return (None, None, None, None, None)
    bdir = d / "backup"
    return (d / "settings.json", d / "history.jsonl", d / "code", bdir, bdir / "pending_verify.flag")


_MOVE_CUSTOM_PHRASES = (
    "move my customizations",
    "move customizations",
    "change save location",
    "change customization location",
    "change customization folder",
)


def _wants_move_customizations(text: str) -> bool:
    cleaned = " ".join(text.strip().lower().strip(".,!?-").split())
    return any(p in cleaned for p in _MOVE_CUSTOM_PHRASES)

def _load_ui_module() -> tuple[object, str]:
    """Load user's custom ui.py if present and valid; otherwise fall back to frozen default ui.py."""
    default_ui = DEFAULT_APP_DIR / "ui.py"
    _, _, user_code_dir, _, _ = _data_paths()
    custom_ui = (user_code_dir / "ui.py") if user_code_dir is not None else None
    if custom_ui is not None and custom_ui.exists():
        try:
            spec = importlib.util.spec_from_file_location("glass_ui_custom", str(custom_ui))
            mod = importlib.util.module_from_spec(spec)
            assert spec is not None and spec.loader is not None
            spec.loader.exec_module(mod)
            return (mod, "")
        except Exception as exc:
            _log_event(f"ui_custom_fallback: {exc!r}")
            spec = importlib.util.spec_from_file_location("glass_ui_default", str(default_ui))
            mod = importlib.util.module_from_spec(spec)
            assert spec is not None and spec.loader is not None
            spec.loader.exec_module(mod)
            return (mod, "Your custom ui.py had an error, so I fell back to the default UI.")
    spec = importlib.util.spec_from_file_location("glass_ui_default", str(default_ui))
    mod = importlib.util.module_from_spec(spec)
    assert spec is not None and spec.loader is not None
    spec.loader.exec_module(mod)
    return (mod, "")


_DEFAULT_UI, _ = _load_ui_module()
DEFAULT_SETTINGS = _DEFAULT_UI.DEFAULT_SETTINGS
_clamp_rgb = _DEFAULT_UI.clamp_rgb
_clamp_settings = _DEFAULT_UI.clamp_settings
_lerp_hex = _DEFAULT_UI.lerp_hex


def _load_active_profile_name() -> str:
    base = _get_user_data_dir()
    if base is None:
        return "default"
    ap = base / "active_profile.json"
    if ap.exists():
        try:
            data = json.loads(ap.read_text(encoding="utf-8"))
            name = str(data.get("active") or "default").strip()
            return name or "default"
        except Exception:
            pass
    return "default"


def _save_active_profile_name(name: str) -> None:
    base = _get_user_data_dir()
    if base is None:
        return
    base.mkdir(parents=True, exist_ok=True)
    (base / "active_profile.json").write_text(json.dumps({"active": name}), encoding="utf-8")


def _profile_slug(name: str) -> str:
    slug = re.sub(r"[^a-z0-9]+", "_", name.strip().lower()).strip("_")
    return slug or "custom"


def _load_settings() -> dict:
    base = _get_user_data_dir()
    if base is not None:
        active = _load_active_profile_name()
        if active.lower() != "default":
            pfile = base / "profiles" / f"{_profile_slug(active)}.json"
            if pfile.exists():
                try:
                    pdata = json.loads(pfile.read_text(encoding="utf-8"))
                    if isinstance(pdata.get("settings"), dict):
                        return _clamp_settings(pdata["settings"])
                except Exception:
                    pass
    return dict(DEFAULT_SETTINGS)


def _save_settings(settings: dict) -> dict:
    clamped = _clamp_settings(settings)
    base = _get_user_data_dir()
    if base is None:
        return clamped
    base.mkdir(parents=True, exist_ok=True)
    settings_path = base / "settings.json"
    tmp = settings_path.with_suffix(".tmp")
    tmp.write_text(json.dumps(clamped, indent=2), encoding="utf-8")
    tmp.replace(settings_path)
    return clamped


def _append_history(kind: str, data: object) -> None:
    _, history_path, _, _, _ = _data_paths()
    if history_path is None:
        return
    try:
        history_path.parent.mkdir(parents=True, exist_ok=True)
        entry = {"ts": time.strftime("%Y-%m-%d %H:%M:%S"), "kind": kind, "data": data}
        with history_path.open("a", encoding="utf-8") as fh:
            fh.write(json.dumps(entry) + "\n")
    except Exception:
        pass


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


_KEEP_CAMERA_PHRASES = (
    "leave the camera",
    "leave camera",
    "keep the camera",
    "keep camera",
)


def _wants_keep_camera(text: str) -> bool:
    cleaned = " ".join(text.strip().lower().strip(".,!?-").split())
    return any(p in cleaned for p in _KEEP_CAMERA_PHRASES)


def _needs_camera_view(text: str) -> bool:
    cleaned = " ".join(text.strip().lower().strip(".,!?-").split())
    return any(p in cleaned for p in _CAMERA_VIEW_PHRASES)


def _is_visual_question(text: str) -> bool:
    raw = text.strip()
    cleaned = " ".join(raw.lower().strip(".,!?-").split())
    return "?" in raw or cleaned.startswith(("what", "who", "where", "how", "describe", "tell me what"))


_TIME_PHRASES = (
    "what time is it",
    "what's the time",
    "whats the time",
    "tell me the time",
    "current time",
)
_DATE_PHRASES = (
    "what day is it",
    "what's the date",
    "whats the date",
    "what is today's date",
    "what is the date",
)
_MEDIA_PAUSE_PHRASES = (
    "pause",
    "pause video",
    "pause the video",
    "pause music",
    "pause media",
)
_MEDIA_RESUME_PHRASES = (
    "resume",
    "resume video",
    "resume the video",
    "unpause",
    "play video",
    "play the video",
)
_FAST_DISMISS_PHRASES = (
    "turn back into a dot",
    "you can go now",
    "im done with you for now",
    "i'm done with you for now",
    "thats all thanks",
    "that's all thanks",
    "bye",
    "goodbye",
    "good bye",
    "see you",
)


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


def _gsmtc_play_any() -> bool:
    """Resume any currently paused GSMTC session."""
    body = """
foreach ($s in $mgr.GetSessions()) {
    $pb = $s.GetPlaybackInfo()
    if ($pb.PlaybackStatus -ne 'Playing') {
        $ok = Await ($s.TryPlayAsync()) ([bool])
        if ($ok) { Write-Output $s.SourceAppUserModelId }
    }
}
"""
    out = _run_gsmtc_ps(body)
    return bool(out)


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

    @staticmethod
    def _split_sentences(text: str) -> list[str]:
        parts = [p.strip() for p in re.split(r"(?<=[.!?])\s+", text) if p.strip()]
        return parts or ([text] if text else [])

    def _synth_edge_tts(self, text: str, idx: int) -> Path:
        mp3_path = self._temp_dir / f"tts_{idx % 8}.mp3"
        asyncio.run(edge_tts.Communicate(text, VOICE_NAME, rate="+12%").save(str(mp3_path)))
        return mp3_path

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
        sentences = self._split_sentences(cleaned)
        total_words = max(1, len(cleaned.split()))

        try:
            if len(sentences) == 1:
                self._counter += 1
                mp3_path = self._synth_edge_tts(sentences[0], self._counter)
                if not self._stop_event.is_set():
                    self._play_mp3_blocking(mp3_path, on_level, on_progress)
                return

            # Pipeline TTS synthesis: start speaking sentence 1 immediately while 2..N synthesize
            base_idx = self._counter + 1
            self._counter += len(sentences)
            ready_q: queue.Queue[tuple[int, Path | None]] = queue.Queue()

            def _prefetch() -> None:
                for i in range(1, len(sentences)):
                    if self._stop_event.is_set():
                        break
                    try:
                        p = self._synth_edge_tts(sentences[i], base_idx + i)
                        ready_q.put((i, p))
                    except Exception:
                        ready_q.put((i, None))

            prefetch_t = threading.Thread(target=_prefetch, daemon=True)
            prefetch_t.start()

            cum_words = 0
            for i, sent in enumerate(sentences):
                if self._stop_event.is_set():
                    break
                sent_words = max(1, len(sent.split()))
                if i == 0:
                    mp3_path = self._synth_edge_tts(sent, base_idx)
                else:
                    idx_got, mp3_path = ready_q.get()
                    while idx_got != i and not self._stop_event.is_set():
                        idx_got, mp3_path = ready_q.get()

                if self._stop_event.is_set():
                    break

                def _sent_progress(local_p: float, cw: int = cum_words, sw: int = sent_words) -> None:
                    if on_progress:
                        on_progress(min(1.0, (cw + local_p * sw) / total_words))

                if mp3_path is not None:
                    self._play_mp3_blocking(mp3_path, on_level, _sent_progress)
                else:
                    self._fallback_windows_tts(sent)
                cum_words += sent_words
                if on_progress and not self._stop_event.is_set():
                    on_progress(min(1.0, cum_words / total_words))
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
        self._toast_unwrap_sync = False
        self._pending_toast: tuple[str, str, int] | None = None
        self._tray_icon: pystray.Icon | None = None
        self._anim_mode = "idle"  # idle | wrap_in | active | unwrap_out
        self._anim_t = 0.0
        self._was_active = False

        self.settings = _load_settings()
        self.active_profile_name = _load_active_profile_name()
        self._has_unsaved_custom = False
        self._awaiting_profile_save_name = False
        self.camera_active = False
        self.keep_camera_on = False
        self._cam_cap = None
        self._cam_frame_bgr = None
        self._cam_lock = threading.Lock()
        self._cam_last_rgb = None
        self._cam_preview_w = int(self.settings["camera_size"])
        self._cam_preview_h = int(self.settings["camera_size"])
        self._cam_anim_mode = "hidden"  # hidden | growing | open | shrinking
        self._cam_anim_t = 0.0
        self._cam_loop_running = False
        self._cam_point_xy: tuple[int, int] = (-1, -1)
        self._cam_highlights: list[dict] = []
        self._paused_media_ids: list[str] = []

        self._ui_mod, self._ui_fallback_msg = _load_ui_module()
        self._setup_overlay()
        self._build_canvas()
        self._apply_settings(self.settings, save=False)
        self._start_tray()

        if self._ui_fallback_msg:
            self._show_toast("UI Fallback", self._ui_fallback_msg)
            threading.Thread(target=lambda m=self._ui_fallback_msg: self.speaker.speak(m), daemon=True).start()
        else:
            self._show_toast("Ready", "Press F8 to talk · Right-click tray icon for Mic/Vision modes")
        self.after(30, self._drain_ui_queue)
        self.after(45, self._animate_glow)
        self.after(60, self._poll_hotkeys)
        self.after(2000, self._clear_pending_verify)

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
        try:
            self.glow = self._ui_mod.DivineGoldenGlow(self, self.screen_w, self.screen_h)
        except Exception as exc:
            _log_event(f"ui_glow_fallback: {exc!r}")
            self._ui_mod = _DEFAULT_UI
            self._ui_fallback_msg = "Your custom ui.py had a runtime error, so I fell back to the default UI."
            self.glow = _DEFAULT_UI.DivineGoldenGlow(self, self.screen_w, self.screen_h)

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

        try:
            self.cam_preview = self._ui_mod.GoldenCameraPreview(
                self,
                self.screen_w,
                self.screen_h,
                self._cam_preview_w,
                self._cam_preview_h,
                int(self.settings.get("camera_offset_x", 22)),
                int(self.settings.get("camera_offset_y", 92)),
                str(self.settings.get("camera_shape", "circle")),
                tuple(self.settings.get("glow_color_rgb", [255, 188, 42])),
                bool(self.settings.get("glow_enabled", True)),
            )
        except Exception as exc:
            _log_event(f"ui_cam_fallback: {exc!r}")
            self._ui_mod = _DEFAULT_UI
            self._ui_fallback_msg = "Your custom ui.py had a runtime error, so I fell back to the default UI."
            self.cam_preview = _DEFAULT_UI.GoldenCameraPreview(
                self, self.screen_w, self.screen_h, self._cam_preview_w, self._cam_preview_h
            )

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

    def _clear_pending_verify(self) -> None:
        _, _, _, _, pending_flag = _data_paths()
        if pending_flag is not None and pending_flag.exists():
            try:
                pending_flag.unlink()
            except OSError:
                pass

    def _pick_folder_on_ui(self, title: str) -> Path | None:
        done_ev = threading.Event()
        chosen: list[str] = []

        def _ask() -> None:
            try:
                sel = filedialog.askdirectory(parent=self, title=title)
                chosen.append(sel or "")
            finally:
                done_ev.set()

        if threading.current_thread() is threading.main_thread():
            _ask()
        else:
            self._ui(_ask)
            done_ev.wait(timeout=120.0)
        val = chosen[0].strip() if chosen else ""
        return Path(val) if val else None

    def _prompt_user_data_dir(self, prompt_msg: str, title: str = "Choose Glass Assistant Customization Folder") -> Path | None:
        self._ui(lambda m=prompt_msg: self._show_toast("Glass Assistant", m))
        self.speaker.speak(prompt_msg)
        picked = self._pick_folder_on_ui(title)
        if picked is not None:
            picked.mkdir(parents=True, exist_ok=True)
            _set_user_data_dir(picked)
        return picked

    def _move_customizations(self) -> tuple[bool, bool, str]:
        """Ask user for a new folder and move existing customization data there. Returns (ok, needs_restart, msg)."""
        old_dir = _get_user_data_dir()
        new_dir = self._prompt_user_data_dir(
            "Where should I move your customizations? Please pick a folder.",
            "Move Glass Assistant Customizations",
        )
        if new_dir is None:
            return (False, False, "Cancelled — your save location stayed the same.")
        if old_dir is not None and old_dir.resolve() != new_dir.resolve():
            for name in ("settings.json", "history.jsonl", "active_profile.json", "profiles", "code", "backup"):
                src = old_dir / name
                dst = new_dir / name
                if src.exists():
                    if dst.exists():
                        if dst.is_dir():
                            shutil.rmtree(dst, ignore_errors=True)
                        else:
                            dst.unlink()
                    shutil.move(str(src), str(dst))
        _set_user_data_dir(new_dir)
        return (True, False, f"Moved your customizations to {new_dir}.")

    def _apply_settings(self, patch: dict, save: bool = True) -> None:
        merged = dict(self.settings)
        merged.update(patch or {})
        self.settings = _save_settings(merged) if save else _clamp_settings(merged)
        if save and patch:
            _append_history("settings", patch)

        sz = int(self.settings["camera_size"])
        ox = int(self.settings.get("camera_offset_x", 22))
        oy = int(self.settings.get("camera_offset_y", 92))
        new_shape = str(self.settings.get("camera_shape", "circle"))
        shape_changed = new_shape != self.cam_preview.shape
        self.cam_preview.shape = new_shape
        self.cam_preview.glow_rgb = tuple(self.settings["glow_color_rgb"])
        self.cam_preview.glow_enabled = bool(self.settings.get("glow_enabled", True))
        if shape_changed or sz != self._cam_preview_w or ox != self.cam_preview.offset_x or oy != self.cam_preview.offset_y:
            self._cam_preview_w = sz
            self._cam_preview_h = int(round(sz * 0.75)) if new_shape == "rectangle" else sz
            self.cam_preview.resize(sz, ox, oy)

        tx = int(self.settings["toast_x"])
        ty = int(self.settings["toast_y"])
        tfont = str(self.settings.get("toast_font", "Segoe UI"))
        tsize = int(self.settings.get("toast_size", 11))
        self.canvas.coords(self._toast_title_shadow, tx + 1, ty + 1)
        self.canvas.coords(self._toast_body_shadow, tx + 1, ty + 22)
        self.canvas.coords(self._toast_title, tx, ty)
        self.canvas.coords(self._toast_body, tx, ty + 21)
        self.canvas.itemconfigure(self._toast_title_shadow, font=(tfont, max(8, tsize - 1), "bold"))
        self.canvas.itemconfigure(self._toast_title, font=(tfont, max(8, tsize - 1), "bold"))
        self.canvas.itemconfigure(self._toast_body_shadow, font=(tfont, tsize, "bold"))
        self.canvas.itemconfigure(self._toast_body, font=(tfont, tsize, "bold"))

        self.glow.rebuild(
            float(self.settings["glow_reach_ratio"]),
            tuple(self.settings["glow_color_rgb"]),
            tuple(self.settings["orb_color_rgb"]),
            int(self.settings.get("orb_size", 22)),
            bool(self.settings.get("glow_enabled", True)),
        )

    def _reload_ui_module(self) -> str:
        """Hot-reload ui.py (custom or default) on the Tk main thread with zero flicker."""
        if threading.current_thread() is not threading.main_thread():
            ev = threading.Event()
            res: list[str] = [""]

            def _do() -> None:
                try:
                    res[0] = self._reload_ui_module()
                finally:
                    ev.set()

            self._ui(_do)
            ev.wait(timeout=5.0)
            return res[0]

        new_mod, fb_msg = _load_ui_module()
        try:
            new_glow = new_mod.DivineGoldenGlow(self, self.screen_w, self.screen_h)
            new_cam = new_mod.GoldenCameraPreview(
                self,
                self.screen_w,
                self.screen_h,
                int(self.settings["camera_size"]),
                int(self.settings["camera_size"]),
                int(self.settings.get("camera_offset_x", 22)),
                int(self.settings.get("camera_offset_y", 92)),
                str(self.settings.get("camera_shape", "circle")),
                tuple(self.settings["glow_color_rgb"]),
                bool(self.settings.get("glow_enabled", True)),
            )
        except Exception as exc:
            _log_event(f"ui_reload_fallback: {exc!r}")
            new_mod = _DEFAULT_UI
            new_glow = _DEFAULT_UI.DivineGoldenGlow(self, self.screen_w, self.screen_h)
            new_cam = _DEFAULT_UI.GoldenCameraPreview(
                self, self.screen_w, self.screen_h, int(self.settings["camera_size"]), int(self.settings["camera_size"])
            )
            fb_msg = "Your custom ui.py had an error, so I fell back to the default UI."

        # Copy active glow mode & intensity onto new layered windows BEFORE closing old ones (zero flicker)
        old_mode = getattr(self.glow, "_mode", "none")
        old_alpha = max(0.0, getattr(self.glow, "current_alpha", 0) / 255.0)
        old_glow = self.glow
        old_cam = self.cam_preview

        self._ui_mod = new_mod
        self.glow = new_glow
        self.cam_preview = new_cam
        self._apply_settings(self.settings, save=False)
        if old_mode == "full" and old_alpha > 0:
            self.glow.set_full_intensity(old_alpha)
        elif old_mode == "dot" and old_alpha > 0:
            self.glow.set_dot_intensity(old_alpha)

        old_glow.close()
        old_cam.close()
        try:
            old_glow.win.destroy()
            old_cam.win.destroy()
        except Exception:
            pass
        return fb_msg

    def _apply_code_edits(self, edits: list[dict]) -> tuple[bool, str]:
        """Backup user ui.py, apply exact edits into USER_CODE_DIR/ui.py ONLY, syntax-check, and restore on failure."""
        allowed = {"ui.py"}
        settings_path, _, user_code_dir, backup_dir, pending_flag = _data_paths()
        if user_code_dir is None or backup_dir is None or pending_flag is None:
            return (False, "No customization folder selected.")
        user_code_dir.mkdir(parents=True, exist_ok=True)
        backup_dir.mkdir(parents=True, exist_ok=True)
        ufile = user_code_dir / "ui.py"
        if not ufile.exists():
            shutil.copy2(DEFAULT_APP_DIR / "ui.py", ufile)
        shutil.copy2(ufile, backup_dir / "ui.py")
        if settings_path is not None and settings_path.exists():
            shutil.copy2(settings_path, backup_dir / "settings.json")

        def _restore() -> None:
            bak = backup_dir / "ui.py"
            if bak.exists():
                shutil.copy2(bak, user_code_dir / "ui.py")
            bak_s = backup_dir / "settings.json"
            if bak_s.exists() and settings_path is not None:
                shutil.copy2(bak_s, settings_path)

        try:
            for item in edits:
                fname = str(item.get("file") or "")
                target = str(item.get("target") or "")
                replacement = str(item.get("replacement") or "")
                if fname not in allowed or not target:
                    raise ValueError(f"Only ui.py may be edited, not {fname}")
                content = ufile.read_text(encoding="utf-8")
                if target not in content:
                    raise ValueError(f"Target snippet not found in {fname}")
                ufile.write_text(content.replace(target, replacement, 1), encoding="utf-8")

            py_compile.compile(str(ufile), doraise=True)
            _append_history("code_edits", edits)
            fb_msg = self._reload_ui_module()
            if fb_msg:
                _restore()
                self._reload_ui_module()
                return (False, fb_msg)
            return (True, "")
        except Exception as exc:
            _restore()
            return (False, str(exc))

    def _reset_to_default(self) -> bool:
        """Clear user customizations and restore default settings + default ui.py."""
        settings_path, _, user_code_dir, _, pending_flag = _data_paths()
        _append_history("reset", "default")
        if settings_path is not None and settings_path.exists():
            try:
                settings_path.unlink()
            except OSError:
                pass
        had_custom_code = user_code_dir is not None and user_code_dir.exists()
        if had_custom_code and user_code_dir is not None:
            shutil.rmtree(user_code_dir, ignore_errors=True)
        if pending_flag is not None and pending_flag.exists():
            try:
                pending_flag.unlink()
            except OSError:
                pass
        self._apply_settings(DEFAULT_SETTINGS, save=False)
        if had_custom_code:
            self._reload_ui_module()
        return False

    def _save_profile(self, name: str) -> str:
        clean_name = " ".join(name.strip().strip(".,!?-").split())
        if not clean_name or clean_name.lower() == "default":
            clean_name = f"custom {time.strftime('%H%M')}"
        base = _get_user_data_dir()
        if base is None:
            base = self._prompt_user_data_dir("Where should I save your customizations? Please pick a folder.")
            if base is None:
                return "Cancelled — I didn't save that profile."
        pdir = base / "profiles"
        pdir.mkdir(parents=True, exist_ok=True)
        slug = _profile_slug(clean_name)
        _, _, user_code_dir, _, _ = _data_paths(base)
        has_code = user_code_dir is not None and user_code_dir.exists()
        if has_code and user_code_dir is not None:
            pcode = pdir / f"{slug}_code"
            if pcode.exists():
                shutil.rmtree(pcode, ignore_errors=True)
            shutil.copytree(user_code_dir, pcode)
        pfile = pdir / f"{slug}.json"
        pfile.write_text(
            json.dumps({"name": clean_name, "settings": self.settings, "has_code": has_code}, indent=2),
            encoding="utf-8",
        )
        _save_active_profile_name(clean_name)
        self.active_profile_name = clean_name
        self._has_unsaved_custom = False
        _append_history("profile_save", {"name": clean_name, "settings": self.settings})
        return f"Saved profile as {clean_name}."

    def _discard_unsaved_custom(self) -> tuple[bool, str]:
        self._has_unsaved_custom = False
        _, needs_restart, _ = self._switch_profile(self.active_profile_name)
        return (needs_restart, f"Discarded unsaved changes and went back to {self.active_profile_name}.")

    def _switch_profile(self, query: str) -> tuple[bool, bool, str]:
        """Switch to 'default' or a saved named profile. Returns (found, needs_restart, reply)."""
        q = " ".join(query.strip().lower().strip(".,!?-").split())
        base = _get_user_data_dir()
        _, _, user_code_dir, _, _ = _data_paths(base)

        if not q or "default" in q:
            if base is not None:
                _save_active_profile_name("default")
            self.active_profile_name = "default"
            self._has_unsaved_custom = False
            had_code = user_code_dir is not None and user_code_dir.exists()
            if had_code and user_code_dir is not None:
                shutil.rmtree(user_code_dir, ignore_errors=True)
            self._ui(lambda: self._apply_settings(DEFAULT_SETTINGS, save=False))
            if had_code:
                self._ui(self._reload_ui_module)
            return (True, False, "Switched back to default.")

        if base is None or not (base / "profiles").exists():
            return (False, False, "You don't have any saved profiles yet.")

        pfiles = sorted((base / "profiles").glob("*.json"))
        match_data = None
        match_slug = ""
        for pf in pfiles:
            try:
                pdata = json.loads(pf.read_text(encoding="utf-8"))
            except Exception:
                continue
            pname = str(pdata.get("name") or pf.stem.replace("_", " ")).strip()
            pl = pname.lower()
            if pl == q or q in pl or pl in q:
                match_data = pdata
                match_slug = pf.stem
                break
        if match_data is None:
            return (False, False, f"I couldn't find a profile called {query}.")

        target_name = str(match_data.get("name") or match_slug)
        target_settings = _clamp_settings(match_data.get("settings") or {})
        _save_active_profile_name(target_name)
        self.active_profile_name = target_name
        self._has_unsaved_custom = False
        self._ui(lambda s=target_settings: self._apply_settings(s, save=False))

        pcode = base / "profiles" / f"{match_slug}_code"
        if match_data.get("has_code") and pcode.exists() and user_code_dir is not None:
            if user_code_dir.exists():
                shutil.rmtree(user_code_dir, ignore_errors=True)
            shutil.copytree(pcode, user_code_dir)
            self._ui(self._reload_ui_module)
        elif user_code_dir is not None and user_code_dir.exists():
            shutil.rmtree(user_code_dir, ignore_errors=True)
            self._ui(self._reload_ui_module)

        return (True, False, f"Switched to {target_name}.")

    def _list_profiles_text(self) -> str:
        base = _get_user_data_dir()
        names = ["default"]
        if base is not None and (base / "profiles").exists():
            for pf in sorted((base / "profiles").glob("*.json")):
                try:
                    pdata = json.loads(pf.read_text(encoding="utf-8"))
                    names.append(str(pdata.get("name") or pf.stem.replace("_", " ")))
                except Exception:
                    pass
        if len(names) == 1:
            return "You only have the default profile so far."
        return f"Your profiles are {', '.join(names)}. Currently using {self.active_profile_name}."

    def _restart_self(self) -> None:
        self._on_close()
        _, _, user_code_dir, _, _ = _data_paths()
        target_dir = user_code_dir if (user_code_dir is not None and (user_code_dir / "app.py").exists()) else DEFAULT_APP_DIR
        env = dict(os.environ)
        env["GLASS_DEFAULT_DIR"] = str(DEFAULT_APP_DIR)
        subprocess.Popen([sys.executable, str(target_dir / "app.py")], cwd=str(target_dir), env=env)

    def _sample_top_left_bg(self) -> tuple[float, tuple[int, int, int]]:
        try:
            with mss.mss() as sct:
                mon = sct.monitors[1]
                shot = sct.grab(
                    {
                        "left": mon["left"] + int(self.settings.get("toast_x", 70)),
                        "top": mon["top"] + int(self.settings.get("toast_y", 110)),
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
        tc = self.settings.get("toast_color_rgb") or []
        if isinstance(tc, list) and len(tc) == 3:
            body_col = f"#{int(tc[0]):02x}{int(tc[1]):02x}{int(tc[2]):02x}"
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

    def _apply_toast_fade(self, t: float) -> None:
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

    def _step_toast_fade(self, seq: int, step: int) -> None:
        if seq != self._toast_seq:
            return
        steps = 10
        if step >= steps:
            self._hide_toast_if_current(seq)
            return
        self._apply_toast_fade((step + 1) / steps)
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
            self._toast_unwrap_sync = False
            if self._anim_mode == "idle":
                self._anim_mode = "dot_fade_out"
                self._anim_t = 1.0
            elif self._anim_mode in ("dot_fade_in", "unwrap_out"):
                self._anim_mode = "wrap_in"
        elif not is_active and self._was_active:
            if self.camera_active and not self.keep_camera_on:
                self._stop_camera()
            self._resume_media_on_orb()
            self._pending_toast = None
            self._toast_seq += 1
            if self._anim_mode == "dot_fade_out":
                self._hide_toast_if_current(self._toast_seq)
                self._toast_unwrap_sync = False
                self._anim_mode = "dot_fade_in"
            else:
                self._toast_unwrap_sync = True
                self._anim_mode = "unwrap_out"
                self._anim_t = max(0.0, self._anim_t)
        if not is_active and self.camera_active and not self.keep_camera_on:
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
            self._anim_t = min(1.0, self._anim_t + 0.034 * float(self.settings["anim_speed"]))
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
            self._anim_t = max(0.0, self._anim_t - 0.034 * float(self.settings["anim_speed"]))
            eased = self._ease_in_out(self._anim_t)
            if self._anim_t > 0.01:
                self.glow.set_wrap_progress(eased, intensity=0.85)
                if self._toast_unwrap_sync:
                    self._apply_toast_fade(1.0 - eased)
            else:
                self.glow.set_dot_intensity(0.0)
                if self._toast_unwrap_sync:
                    self._hide_toast_if_current(self._toast_seq)
                    self._toast_unwrap_sync = False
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
            self.keep_camera_on = False
            self._cam_highlights.clear()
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
        if self._cam_anim_mode in ("hidden", "shrinking"):
            self._cam_anim_mode = "growing"
        if not self._cam_loop_running:
            self._cam_loop_running = True
            self._update_camera_preview()

    def _hide_camera_preview(self) -> None:
        self._cam_point_xy = (-1, -1)
        if self._cam_anim_mode in ("growing", "open"):
            self._cam_anim_mode = "shrinking"
            if not self._cam_loop_running:
                self._cam_loop_running = True
                self._update_camera_preview()
        elif self._cam_anim_mode == "hidden":
            self.cam_preview.hide()
            self._cam_last_rgb = None

    def _set_camera_point_marker(self, x_1000: int, y_1000: int) -> None:
        if (
            not self.camera_active
            or x_1000 < 0
            or y_1000 < 0
            or x_1000 > 1000
            or y_1000 > 1000
        ):
            self._cam_point_xy = (-1, -1)
            return
        self._cam_point_xy = (x_1000, y_1000)

    def _add_camera_highlight(self, hl_dict: dict) -> None:
        box = hl_dict.get("box_1000")
        if not isinstance(box, list) or len(box) != 4:
            return
        try:
            x0, y0, x1, y1 = [max(0.0, min(1.0, float(v) / 1000.0)) for v in box]
        except (TypeError, ValueError):
            return
        if x1 <= x0 + 0.02 or y1 <= y0 + 0.02:
            return
        col = _clamp_rgb(hl_dict.get("color_rgb"), [255, 80, 80])
        label = str(hl_dict.get("label") or "object")

        with self._cam_lock:
            frame = None if self._cam_frame_bgr is None else self._cam_frame_bgr.copy()
            tpl = None
            tw, th = 320, 240
            if frame is not None:
                small = cv2.resize(frame, (tw, th), interpolation=cv2.INTER_AREA)
                tx0 = max(0, min(tw - 14, int(round(x0 * tw))))
                ty0 = max(0, min(th - 14, int(round(y0 * th))))
                tx1 = max(tx0 + 12, min(tw, int(round(x1 * tw))))
                ty1 = max(ty0 + 12, min(th, int(round(y1 * th))))
                tpl = small[ty0:ty1, tx0:tx1].copy()
            self._cam_highlights.append(
                {
                    "label": label,
                    "color": (col[0], col[1], col[2]),
                    "box_norm": [x0, y0, x1, y1],
                    "tpl": tpl,
                    "tw": tw,
                    "th": th,
                }
            )

    def _track_camera_highlights(self, frame_bgr: np.ndarray) -> list[tuple[tuple[float, float, float, float], tuple[int, int, int]]]:
        """Track active highlights using local-window template matching and map to 1:1 circle coords."""
        if not self._cam_highlights:
            return []
        fh, fw = frame_bgr.shape[:2]
        side = min(fw, fh)
        sx0 = (fw - side) / 2.0
        sy0 = (fh - side) / 2.0

        out: list[tuple[tuple[float, float, float, float], tuple[int, int, int]]] = []
        small_cache: dict[tuple[int, int], np.ndarray] = {}
        for hl in self._cam_highlights:
            bx0, by0, bx1, by1 = hl["box_norm"]
            tpl = hl.get("tpl")
            tw, th = hl["tw"], hl["th"]
            if tpl is not None and tpl.size > 0:
                if (tw, th) not in small_cache:
                    small_cache[(tw, th)] = cv2.resize(frame_bgr, (tw, th), interpolation=cv2.INTER_AREA)
                small = small_cache[(tw, th)]
                t_h, t_w = tpl.shape[:2]
                cx = (bx0 + bx1) * 0.5 * tw
                cy = (by0 + by1) * 0.5 * th
                rx0 = max(0, int(cx - tw * 0.35))
                ry0 = max(0, int(cy - th * 0.35))
                rx1 = min(tw, int(cx + tw * 0.35))
                ry1 = min(th, int(cy + th * 0.35))
                roi = small[ry0:ry1, rx0:rx1]
                if roi.shape[0] >= t_h and roi.shape[1] >= t_w:
                    res = cv2.matchTemplate(roi, tpl, cv2.TM_CCOEFF_NORMED)
                    _, max_val, _, max_loc = cv2.minMaxLoc(res)
                    if max_val >= 0.42:
                        nx0 = (rx0 + max_loc[0]) / float(tw)
                        ny0 = (ry0 + max_loc[1]) / float(th)
                        nx1 = nx0 + t_w / float(tw)
                        ny1 = ny0 + t_h / float(th)
                        hl["box_norm"] = [
                            0.65 * nx0 + 0.35 * bx0,
                            0.65 * ny0 + 0.35 * by0,
                            0.65 * nx1 + 0.35 * bx1,
                            0.65 * ny1 + 0.35 * by1,
                        ]
                        bx0, by0, bx1, by1 = hl["box_norm"]

            # Map full-frame 0..1 box into preview coords (full FOV for rectangle, 1:1 crop otherwise)
            if self.cam_preview.shape == "rectangle":
                sq_x0, sq_y0, sq_x1, sq_y1 = bx0, by0, bx1, by1
            else:
                sq_x0 = max(0.0, min(1.0, (bx0 * fw - sx0) / float(side)))
                sq_y0 = max(0.0, min(1.0, (by0 * fh - sy0) / float(side)))
                sq_x1 = max(0.0, min(1.0, (bx1 * fw - sx0) / float(side)))
                sq_y1 = max(0.0, min(1.0, (by1 * fh - sy0) / float(side)))
            if sq_x1 > sq_x0 + 0.02 and sq_y1 > sq_y0 + 0.02:
                out.append(((sq_x0, sq_y0, sq_x1, sq_y1), hl["color"]))
        return out

    def _update_camera_preview(self) -> None:
        if self._cam_anim_mode == "hidden":
            self._cam_loop_running = False
            return

        if self._cam_anim_mode == "growing":
            self._cam_anim_t = min(1.0, self._cam_anim_t + 0.055)
            if self._cam_anim_t >= 1.0:
                self._cam_anim_mode = "open"
        elif self._cam_anim_mode == "shrinking":
            self._cam_anim_t = max(0.0, self._cam_anim_t - 0.055)
            if self._cam_anim_t <= 0.0:
                self._cam_anim_mode = "hidden"
                self._cam_loop_running = False
                self.cam_preview.hide()
                self._cam_last_rgb = None
                return

        hl_draw: list[tuple[tuple[float, float, float, float], tuple[int, int, int]]] = []
        if self.camera_active:
            with self._cam_lock:
                frame = None if self._cam_frame_bgr is None else self._cam_frame_bgr.copy()
            if frame is not None:
                self._cam_last_rgb = Image.fromarray(cv2.cvtColor(frame, cv2.COLOR_BGR2RGB))
                hl_draw = self._track_camera_highlights(frame)

        e = self._ease_in_out(self._cam_anim_t)
        cur_w = max(14, int(round(14 + (self._cam_preview_w - 14) * e)))
        cur_h = max(14, int(round(14 + (self._cam_preview_h - 14) * e)))
        pulse = 0.5 + 0.5 * math.sin(self.phase * 1.4)

        src = self._cam_last_rgb or Image.new("RGB", (cur_w, cur_h), (24, 19, 11))
        pt = self._cam_point_xy if (self.camera_active and e >= 0.8) else (-1, -1)
        self.cam_preview.render(src, cur_w, cur_h, pulse, pt, hl_draw if e >= 0.8 else None)
        self.after(40, self._update_camera_preview)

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
        self.cam_preview.close()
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

            if cleaned_user in _TIME_PHRASES:
                now = datetime.now()
                reply = f"It's {now.strftime('%I:%M %p').lstrip('0')}."
                self._speak_reply(user_text, reply, [], expect_reply=False, user_text=user_text)
                return
            if cleaned_user in _DATE_PHRASES:
                now = datetime.now()
                reply = f"Today is {now.strftime('%A, %B')} {now.day}."
                self._speak_reply(user_text, reply, [], expect_reply=False, user_text=user_text)
                return
            if cleaned_user in _MEDIA_PAUSE_PHRASES:
                self._paused_media_ids.clear()
                _gsmtc_pause_playing()
                self._speak_reply(user_text, "Paused.", [], expect_reply=False, user_text=user_text)
                return
            if cleaned_user in _MEDIA_RESUME_PHRASES:
                if self._paused_media_ids:
                    ids = list(self._paused_media_ids)
                    self._paused_media_ids.clear()
                    _gsmtc_resume_sessions(ids)
                else:
                    _gsmtc_play_any()
                self._speak_reply(user_text, "Resumed.", [], expect_reply=False, user_text=user_text)
                return
            if cleaned_user in _FAST_DISMISS_PHRASES:
                self._speak_reply(
                    user_text,
                    "Talk to you later.",
                    [],
                    expect_reply=False,
                    end_conversation=True,
                    user_text=user_text,
                )
                return

            if self._awaiting_profile_save_name:
                self._awaiting_profile_save_name = False
                if cleaned_user in ("cancel", "never mind", "nevermind", "stop", "discard"):
                    self._speak_reply(user_text, "Cancelled saving profile.", [], expect_reply=False, user_text=user_text)
                else:
                    msg = self._save_profile(user_text)
                    self._speak_reply(user_text, msg, [], expect_reply=False, user_text=user_text)
                return

            if self._has_unsaved_custom and cleaned_user in ("discard", "throw it away", "undo", "never mind", "nevermind"):
                d_restart, d_msg = self._discard_unsaved_custom()
                self._speak_reply(user_text, d_msg, [], expect_reply=False, user_text=user_text, restart_after=d_restart)
                return

            if cleaned_user in ("vision on", "see my screen", "watch my screen", "allow screen", "screen vision on"):
                self.screen_mode_idx = 1  # always
                self._speak_reply(user_text, "Screen vision is on.", [], expect_reply=True, user_text=user_text)
                return
            if cleaned_user in ("vision off", "screen vision off", "stop seeing my screen"):
                self.screen_mode_idx = 2  # off
                self._speak_reply(user_text, "Screen vision is off.", [], expect_reply=False, user_text=user_text)
                return
            if cleaned_user in ("vision auto", "screen vision auto"):
                self.screen_mode_idx = 0  # auto
                self._speak_reply(user_text, "Screen vision set to auto.", [], expect_reply=True, user_text=user_text)
                return

            if _wants_move_customizations(user_text):
                _, mv_restart, mv_msg = self._move_customizations()
                self._speak_reply(user_text, mv_msg, [], expect_reply=False, user_text=user_text, restart_after=mv_restart)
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
                needs_restart = False
                if result.get("reset_to_default"):
                    needs_restart = self._reset_to_default()
                else:
                    settings_patch = result.get("settings_patch") or {}
                    code_edits = result.get("code_edits") or []
                    wants_custom = (isinstance(settings_patch, dict) and bool(settings_patch)) or (
                        isinstance(code_edits, list) and bool(code_edits)
                    )
                    if wants_custom and _get_user_data_dir() is None:
                        picked = self._prompt_user_data_dir(
                            "Where should I save your customizations? Please pick a folder."
                        )
                        if picked is None:
                            wants_custom = False
                            reply = "Okay, I didn't save any customizations."
                    if wants_custom:
                        self._has_unsaved_custom = True
                        if isinstance(settings_patch, dict) and settings_patch:
                            self._ui(lambda p=settings_patch: self._apply_settings(p, save=True))
                        if isinstance(code_edits, list) and code_edits:
                            ok_edit, err_edit = self._apply_code_edits(code_edits)
                            if not ok_edit:
                                reply = f"I couldn't apply that code change safely: {err_edit}"
                    pa = result.get("profile_action")
                    if isinstance(pa, dict):
                        act = str(pa.get("action") or "").lower()
                        pname = str(pa.get("name") or "").strip()
                        if act == "save":
                            if pname:
                                reply = self._save_profile(pname)
                            else:
                                self._awaiting_profile_save_name = True
                                reply = "What should I name this profile?"
                                expect_reply = True
                        elif act == "discard":
                            needs_restart, reply = self._discard_unsaved_custom()
                        elif act == "switch":
                            _, needs_restart, reply = self._switch_profile(pname)
                        elif act == "list":
                            reply = self._list_profiles_text()
                if result.get("keep_camera_on") or _wants_keep_camera(user_text):
                    self.keep_camera_on = True
                    if not self.camera_active:
                        self._start_camera()
                if self.camera_active:
                    px_1000 = int(result.get("point_x_1000", -1))
                    py_1000 = int(result.get("point_y_1000", -1))
                    self._ui(lambda x=px_1000, y=py_1000: self._set_camera_point_marker(x, y))
                    if result.get("highlight_clear"):
                        self._cam_highlights.clear()
                    hl_add = result.get("highlight_add")
                    if isinstance(hl_add, dict):
                        self._add_camera_highlight(hl_add)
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
            restart_after=needs_restart,
        )

    def _speak_reply(
        self,
        running_goal: str,
        reply: str,
        last_actions: list[dict],
        expect_reply: bool,
        end_conversation: bool = False,
        user_text: str = "",
        restart_after: bool = False,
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
            fade_ms = int(self.settings.get("post_speech_fade_ms", 2500))
            self._ui(lambda ms=fade_ms: self._schedule_toast_fade(ms))
            if restart_after:
                self._ui(self._restart_self)
                return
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


def _restore_backup_files() -> None:
    settings_path, _, user_code_dir, backup_dir, _ = _data_paths()
    if backup_dir is None or user_code_dir is None:
        return
    for fname in ("app.py", "brain.py", "actions.py"):
        bak = backup_dir / fname
        if bak.exists():
            user_code_dir.mkdir(parents=True, exist_ok=True)
            shutil.copy2(bak, user_code_dir / fname)
    bak_s = backup_dir / "settings.json"
    if bak_s.exists() and settings_path is not None:
        shutil.copy2(bak_s, settings_path)


def main() -> None:
    enable_dpi_awareness()
    _, _, user_code_dir, _, pending_flag = _data_paths()
    custom_entry = (user_code_dir / "app.py") if user_code_dir is not None else None
    if custom_entry is not None and custom_entry.exists() and APP_DIR.resolve() != user_code_dir.resolve():
        env = dict(os.environ)
        env["GLASS_DEFAULT_DIR"] = str(APP_DIR)
        subprocess.Popen([sys.executable, str(custom_entry)], cwd=str(user_code_dir), env=env)
        sys.exit(0)

    mutex = _ensure_single_instance()
    if mutex is None:
        sys.exit(0)
    try:
        app = GoldenOverlayApp()
        app.mainloop()
    except Exception as exc:
        _log_event(f"startup_crash: {exc!r}")
        if pending_flag is not None and pending_flag.exists():
            try:
                pending_flag.unlink()
            except OSError:
                pass
            _restore_backup_files()
            _, _, uc_dir, _, _ = _data_paths()
            target_dir = uc_dir if (uc_dir is not None and (uc_dir / "app.py").exists()) else DEFAULT_APP_DIR
            env = dict(os.environ)
            env["GLASS_DEFAULT_DIR"] = str(DEFAULT_APP_DIR)
            subprocess.Popen([sys.executable, str(target_dir / "app.py")], cwd=str(target_dir), env=env)
        raise


if __name__ == "__main__":
    main()
