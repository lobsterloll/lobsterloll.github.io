import asyncio
import ctypes
import ctypes.wintypes as wintypes
import math
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path
import tkinter as tk

import customtkinter as ctk
import edge_tts
import numpy as np
import sounddevice as sd
import speech_recognition as sr
from PIL import Image, ImageDraw, ImageFilter, ImageTk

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
MAX_AGENT_STEPS = 30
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
}

INSTANT_COMMANDS: dict[str, tuple[str, list[dict]]] = {
    "walk": ("Walking forward.", [{"type": "hold_start", "keys": "w"}]),
    "walk forward": ("Walking forward.", [{"type": "hold_start", "keys": "w"}]),
    "keep walking": ("Walking forward.", [{"type": "hold_start", "keys": "w"}]),
    "go forward": ("Walking forward.", [{"type": "hold_start", "keys": "w"}]),
    "sprint": ("Sprinting.", [{"type": "hold_start", "keys": "ctrl+w"}]),
    "run": ("Sprinting.", [{"type": "hold_start", "keys": "ctrl+w"}]),
    "keep running": ("Sprinting.", [{"type": "hold_start", "keys": "ctrl+w"}]),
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


def _match_instant_command(text: str) -> tuple[str, list[dict]] | None:
    cleaned = " ".join(text.strip().lower().strip(".,!?-").split())
    if cleaned in INSTANT_COMMANDS:
        return INSTANT_COMMANDS[cleaned]

    # Fast local launch for simple "open <app/game/folder>" without chaining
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
WINDOW_TITLE = "Glass Assistant"


def _mci_send(command: str) -> str:
    buf = ctypes.create_unicode_buffer(256)
    ctypes.windll.winmm.mciSendStringW(command, buf, 255, 0)
    return buf.value


def _ensure_single_instance() -> object | None:
    mutex = ctypes.windll.kernel32.CreateMutexW(None, False, "Local\\GlassDesktopAssistantMutex")
    if ctypes.windll.kernel32.GetLastError() == 183:  # ERROR_ALREADY_EXISTS
        hwnd = ctypes.windll.user32.FindWindowW(None, WINDOW_TITLE)
        if hwnd:
            ctypes.windll.user32.ShowWindow(hwnd, 9)  # SW_RESTORE
            ctypes.windll.user32.SetForegroundWindow(hwnd)
        return None
    return mutex


def _get_work_area() -> tuple[int, int, int, int]:
    rect = wintypes.RECT()
    ctypes.windll.user32.SystemParametersInfoW(0x0030, 0, ctypes.byref(rect), 0)
    return rect.left, rect.top, rect.right, rect.bottom


def _apply_win11_glass_frame(hwnd: int) -> None:
    try:
        # DWMWCP_ROUND = 2 (smooth hardware rounded corners + native drop shadow)
        corner_pref = ctypes.c_int(2)
        ctypes.windll.dwmapi.DwmSetWindowAttribute(
            hwnd, 33, ctypes.byref(corner_pref), ctypes.sizeof(corner_pref)
        )
        # Subtle glossy dark-silver 1px DWM border (COLORREF 0x00BBGGRR -> #343740)
        border_color = ctypes.c_int(0x00403734)
        ctypes.windll.dwmapi.DwmSetWindowAttribute(
            hwnd, 34, ctypes.byref(border_color), ctypes.sizeof(border_color)
        )
    except Exception:
        pass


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

    def speak(self, text: str, on_level: callable = None) -> None:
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
            self._play_mp3_blocking(mp3_path, on_level)
        except Exception:
            if not self._stop_event.is_set():
                self._fallback_windows_tts(cleaned)
        finally:
            self._speaking = False
            if on_level:
                on_level(0.0)

    def _play_mp3_blocking(self, mp3_path: Path, on_level: callable) -> None:
        alias = f"tts_{int(time.time() * 1000)}"
        _mci_send(f'open "{mp3_path}" type mpegvideo alias {alias}')
        try:
            _mci_send(f"play {alias}")
            t0 = time.time()
            while not self._stop_event.is_set():
                mode = _mci_send(f"status {alias} mode").strip().lower()
                if mode != "playing":
                    break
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


class GlossyCapsuleRenderer:
    """Pre-bakes an Apple-style glossy dark-glass capsule and composites smooth bars."""

    def __init__(self, width_px: int, height_px: int) -> None:
        self.w = width_px
        self.h = height_px
        self.ss = 2  # 2x supersampling for crisp anti-aliased edges
        self.sw = width_px * self.ss
        self.sh = height_px * self.ss

        pad_x = int(self.sw * 0.13)
        pad_y = int(self.sh * 0.18)
        self.box = (pad_x, pad_y, self.sw - pad_x, self.sh - pad_y)
        self.radius = (self.box[3] - self.box[1]) // 2

        self._glass_shell = self._bake_glass_shell()
        self._glow_idle = self._bake_glow((220, 228, 245), alpha=26, blur=22)
        self._glow_active = self._bake_glow((110, 195, 255), alpha=72, blur=28)

    def _bake_glow(self, rgb: tuple[int, int, int], alpha: int, blur: int) -> Image.Image:
        layer = Image.new("RGBA", (self.sw, self.sh), (0, 0, 0, 0))
        draw = ImageDraw.Draw(layer)
        x0, y0, x1, y1 = self.box
        draw.rounded_rectangle(
            (x0 + 6, y0 + 6, x1 - 6, y1 + 8),
            radius=self.radius,
            fill=(*rgb, alpha),
        )
        return layer.filter(ImageFilter.GaussianBlur(radius=blur))

    def _bake_glass_shell(self) -> Image.Image:
        x0, y0, x1, y1 = self.box
        cw = x1 - x0
        ch = y1 - y0

        # Vertical smoked-glass gradient body
        grad = Image.new("RGBA", (cw, ch), (0, 0, 0, 0))
        px = grad.load()
        for y in range(ch):
            t = y / max(1, ch - 1)
            # Top lighter charcoal -> deep obsidian center -> subtle bottom bounce
            if t < 0.55:
                k = t / 0.55
                r = int(46 * (1 - k) + 21 * k)
                g = int(49 * (1 - k) + 23 * k)
                b = int(58 * (1 - k) + 29 * k)
            else:
                k = (t - 0.55) / 0.45
                r = int(21 * (1 - k) + 30 * k)
                g = int(23 * (1 - k) + 33 * k)
                b = int(29 * (1 - k) + 41 * k)
            for x in range(cw):
                px[x, y] = (r, g, b, 245)

        mask = Image.new("L", (cw, ch), 0)
        ImageDraw.Draw(mask).rounded_rectangle((0, 0, cw - 1, ch - 1), radius=self.radius, fill=255)

        shell = Image.new("RGBA", (self.sw, self.sh), (0, 0, 0, 0))
        shell.paste(grad, (x0, y0), mask)

        # Curved top glossy specular glass reflection (Apple Aqua / Liquid Glass sheen)
        gloss = Image.new("RGBA", (cw, ch), (0, 0, 0, 0))
        gpx = gloss.load()
        gloss_h = int(ch * 0.48)
        for y in range(gloss_h):
            t = y / max(1, gloss_h - 1)
            a = int(58 * ((1.0 - t) ** 1.7))
            for x in range(cw):
                gpx[x, y] = (255, 255, 255, a)

        gloss_mask = Image.new("L", (cw, ch), 0)
        inset = 5
        ImageDraw.Draw(gloss_mask).rounded_rectangle(
            (inset, inset - 1, cw - 1 - inset, gloss_h + int(self.radius * 0.35)),
            radius=max(8, self.radius - inset),
            fill=255,
        )
        gloss_clipped = Image.new("RGBA", (cw, ch), (0, 0, 0, 0))
        gloss_clipped.paste(gloss, (0, 0), gloss_mask)
        shell.alpha_composite(gloss_clipped, (x0, y0))

        # Crisp specular rim highlight (brighter on top edge, subtle around full capsule)
        rim = Image.new("RGBA", (self.sw, self.sh), (0, 0, 0, 0))
        rdraw = ImageDraw.Draw(rim)
        rdraw.rounded_rectangle(
            (x0, y0, x1 - 1, y1 - 1),
            radius=self.radius,
            outline=(255, 255, 255, 42),
            width=2,
        )
        # Extra bright top-edge specular arc
        top_clip = Image.new("RGBA", (self.sw, self.sh), (0, 0, 0, 0))
        tdraw = ImageDraw.Draw(top_clip)
        tdraw.rounded_rectangle(
            (x0, y0, x1 - 1, y1 - 1),
            radius=self.radius,
            outline=(255, 255, 255, 95),
            width=2,
        )
        fade_mask = Image.new("L", (self.sw, self.sh), 0)
        fpx = fade_mask.load()
        for y in range(y0, min(self.sh, y0 + int(ch * 0.42))):
            t = (y - y0) / max(1, ch * 0.42)
            val = int(255 * (1.0 - t))
            for x in range(x0, x1):
                fpx[x, y] = val
        shell = Image.alpha_composite(shell, rim)
        top_only = Image.new("RGBA", (self.sw, self.sh), (0, 0, 0, 0))
        top_only.paste(top_clip, (0, 0), fade_mask)
        shell = Image.alpha_composite(shell, top_only)
        return shell

    def render_frame(self, mode: str, level: float, phase: float, bg_rgb: tuple[int, int, int]) -> Image.Image:
        canvas = Image.new("RGBA", (self.sw, self.sh), (*bg_rgb, 255))

        if mode in ("listening", "speaking"):
            canvas = Image.alpha_composite(canvas, self._glow_active)
        else:
            canvas = Image.alpha_composite(canvas, self._glow_idle)

        canvas = Image.alpha_composite(canvas, self._glass_shell)

        # Draw 5 minimal rounded glossy white audio bars inside the glass capsule
        draw = ImageDraw.Draw(canvas)
        cx = self.sw // 2
        cy = self.sh // 2
        ch = self.box[3] - self.box[1]

        bar_w = max(8, int(ch * 0.095))
        gap = int(bar_w * 1.95)
        max_bar_h = int(ch * 0.56)
        min_bar_h = bar_w

        profile = (0.46, 0.76, 1.0, 0.76, 0.46)
        offsets = (-2, -1, 0, 1, 2)

        for idx, mult in enumerate(profile):
            if mode == "idle":
                breath = 0.22 + 0.06 * math.sin(phase + idx * 0.55)
                norm_h = breath * mult
                bar_color = (235, 238, 245, 215)
            elif mode == "thinking":
                wave = 0.5 + 0.5 * math.sin(phase * 2.4 - idx * 0.75)
                norm_h = 0.20 + 0.58 * wave
                bar_color = (242, 245, 255, 240)
            elif mode == "listening":
                flutter = 0.78 + 0.22 * math.sin(phase * 3.1 + idx * 1.2)
                norm_h = (0.22 + 0.78 * min(1.0, level * 1.35) * flutter) * mult
                bar_color = (255, 255, 255, 250)
            else:  # speaking
                flutter = 0.75 + 0.25 * math.sin(phase * 2.8 + idx * 1.1)
                norm_h = (0.20 + 0.75 * min(1.0, level) * flutter) * mult
                bar_color = (235, 246, 255, 248)

            bh = max(min_bar_h, min(max_bar_h, int(min_bar_h + norm_h * (max_bar_h - min_bar_h))))
            bx = cx + offsets[idx] * gap
            draw.rounded_rectangle(
                (bx - bar_w // 2, cy - bh // 2, bx + bar_w // 2, cy + bh // 2),
                radius=bar_w // 2,
                fill=bar_color,
            )

        return canvas.resize((self.w, self.h), Image.Resampling.BILINEAR)


class GlassAssistantWindow(ctk.CTk):
    BG_HEX = "#131418"
    BG_RGB = (19, 20, 24)
    SURFACE_HEX = "#1b1d23"
    BORDER_HEX = "#2b2e37"

    def __init__(self) -> None:
        super().__init__()
        ctk.set_appearance_mode("dark")

        self.brain = AntigravityBrain()
        self.speaker = VoiceSpeaker()
        self.recognizer = sr.Recognizer()

        self.state_mode = "idle"  # idle | listening | thinking | speaking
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
        self._manual_listen_pending = False
        self._interrupt_active = False
        self._active_goal = ""
        self._active_plan = ""
        self._f8_was_down = False
        self._drag_x = 0
        self._drag_y = 0
        self._hwnd = 0
        self._last_external_hwnd: int | None = None
        self._capsule_photo: ImageTk.PhotoImage | None = None

        self._setup_window()
        self._build_ui()
        self._position_bottom_right()

        self.bind("<Escape>", lambda _e: self._cancel_active())
        self.after(33, self._animate_capsule)
        self.after(60, self._poll_hotkey)

    def _setup_window(self) -> None:
        self.title(WINDOW_TITLE)
        self.overrideredirect(True)
        self.attributes("-topmost", True)
        self.attributes("-alpha", 0.95)
        self.configure(fg_color=self.BG_HEX)

    def _position_bottom_right(self) -> None:
        scale = self._get_window_scaling()
        logical_w, logical_h = 348, 344
        phys_w = int(round(logical_w * scale))
        phys_h = int(round(logical_h * scale))

        _left, _top, right, bottom = _get_work_area()
        margin = int(round(20 * scale))
        pos_x = max(16, right - phys_w - margin)
        pos_y = max(16, bottom - phys_h - margin)

        # Call base Tk geometry directly with exact physical coordinates to prevent CTk double-scaling
        tk.Tk.geometry(self, f"{phys_w}x{phys_h}+{pos_x}+{pos_y}")
        self.update_idletasks()

        self._hwnd = ctypes.windll.user32.GetParent(self.winfo_id()) or self.winfo_id()
        _apply_win11_glass_frame(self._hwnd)

    def _build_ui(self) -> None:
        scale = self._get_window_scaling()
        font_family = "Segoe UI Variable Text"

        # Subtle glossy top highlight bar inside window
        self.root_frame = ctk.CTkFrame(
            self,
            fg_color=self.BG_HEX,
            corner_radius=0,
        )
        self.root_frame.pack(fill="both", expand=True)

        # Minimal Header Bar (draggable)
        header = ctk.CTkFrame(self.root_frame, fg_color="transparent", height=30)
        header.pack(fill="x", padx=16, pady=(12, 2))
        header.bind("<ButtonPress-1>", self._start_drag)
        header.bind("<B1-Motion>", self._on_drag)

        self.dot_lbl = ctk.CTkLabel(
            header,
            text="●",
            font=ctk.CTkFont(family=font_family, size=10),
            text_color="#8e8e93",
            width=12,
        )
        self.dot_lbl.pack(side="left", padx=(0, 5))
        self.dot_lbl.bind("<ButtonPress-1>", self._start_drag)
        self.dot_lbl.bind("<B1-Motion>", self._on_drag)

        self.status_lbl = ctk.CTkLabel(
            header,
            text="Ready · F8",
            font=ctk.CTkFont(family=font_family, size=12, weight="bold"),
            text_color="#e5e5ea",
        )
        self.status_lbl.pack(side="left")
        self.status_lbl.bind("<ButtonPress-1>", self._start_drag)
        self.status_lbl.bind("<B1-Motion>", self._on_drag)

        close_btn = ctk.CTkButton(
            header,
            text="✕",
            width=24,
            height=24,
            corner_radius=12,
            fg_color="transparent",
            hover_color="#2c1f24",
            text_color="#8e8e93",
            font=ctk.CTkFont(size=11),
            command=self._on_close,
        )
        close_btn.pack(side="right")

        min_btn = ctk.CTkButton(
            header,
            text="—",
            width=24,
            height=24,
            corner_radius=12,
            fg_color="transparent",
            hover_color="#23252d",
            text_color="#8e8e93",
            font=ctk.CTkFont(size=11),
            command=self._minimize_window,
        )
        min_btn.pack(side="right", padx=(0, 2))

        self.wake_btn = ctk.CTkButton(
            header,
            text="Mic: F8",
            width=64,
            height=23,
            corner_radius=11,
            fg_color=self.SURFACE_HEX,
            hover_color="#262932",
            border_width=1,
            border_color=self.BORDER_HEX,
            text_color="#98989f",
            font=ctk.CTkFont(family=font_family, size=11),
            command=self._cycle_voice_mode,
        )
        self.wake_btn.pack(side="right", padx=(0, 6))

        self.screen_btn = ctk.CTkButton(
            header,
            text="Vision: Auto",
            width=78,
            height=23,
            corner_radius=11,
            fg_color=self.SURFACE_HEX,
            hover_color="#262932",
            border_width=1,
            border_color=self.BORDER_HEX,
            text_color="#c7c7cc",
            font=ctk.CTkFont(family=font_family, size=11),
            command=self._cycle_screen_mode,
        )
        self.screen_btn.pack(side="right", padx=(0, 5))

        # Centerpiece: Glossy Apple Liquid-Glass Capsule Button
        cap_phys_w = int(round(196 * scale))
        cap_phys_h = int(round(76 * scale))
        self.renderer = GlossyCapsuleRenderer(cap_phys_w, cap_phys_h)

        self.capsule_canvas = tk.Canvas(
            self.root_frame,
            width=cap_phys_w,
            height=cap_phys_h,
            bg=self.BG_HEX,
            highlightthickness=0,
            bd=0,
            cursor="hand2",
        )
        self.capsule_canvas.pack(pady=(6, 6))
        self.capsule_canvas.bind("<Button-1>", lambda _e: self.toggle_listen())

        # Minimal Spotlight / Apple Intelligence Bottom Input Pill (packed bottom first so it never clips)
        input_pill = ctk.CTkFrame(
            self.root_frame,
            fg_color=self.SURFACE_HEX,
            corner_radius=19,
            border_width=1,
            border_color="#2e323c",
            height=38,
        )
        input_pill.pack(side="bottom", fill="x", padx=16, pady=(0, 14))
        input_pill.pack_propagate(False)

        send_btn = ctk.CTkButton(
            input_pill,
            text="↑",
            width=26,
            height=26,
            corner_radius=13,
            fg_color="#e5e5ea",
            hover_color="#ffffff",
            text_color="#111216",
            font=ctk.CTkFont(family=font_family, size=13, weight="bold"),
            command=self._submit_typed_command,
        )
        send_btn.pack(side="right", padx=(4, 6))

        self.entry = ctk.CTkEntry(
            input_pill,
            placeholder_text="Ask anything…",
            fg_color="transparent",
            border_width=0,
            text_color="#f5f5f7",
            placeholder_text_color="#6e7078",
            font=ctk.CTkFont(family=font_family, size=12),
        )
        self.entry.pack(side="left", fill="both", expand=True, padx=(10, 0), pady=2)
        self.entry.bind("<Return>", lambda _e: self._submit_typed_command())

        # Clean Frosted Glass Transcript Card
        transcript_card = ctk.CTkFrame(
            self.root_frame,
            fg_color=self.SURFACE_HEX,
            corner_radius=16,
            border_width=1,
            border_color="#282b34",
        )
        transcript_card.pack(fill="both", expand=True, padx=16, pady=(2, 10))

        self.chat_box = ctk.CTkTextbox(
            transcript_card,
            height=90,
            fg_color="transparent",
            border_width=0,
            text_color="#f5f5f7",
            font=ctk.CTkFont(family=font_family, size=12),
            wrap="word",
            activate_scrollbars=False,
        )
        self.chat_box.pack(fill="both", expand=True, padx=10, pady=8)
        self.chat_box._textbox.tag_config("prompt", foreground="#8e8e93")
        self.chat_box._textbox.tag_config("reply", foreground="#f5f5f7")
        self.chat_box._textbox.tag_config("meta", foreground="#64d2ff")
        self._render_conversation(
            user_text="",
            reply_text="Tap the glass pill or press F8 to talk, or ask anything below.",
            actions_list=[],
        )

    def _start_drag(self, event: tk.Event) -> None:
        self._drag_x = event.x_root - self.winfo_x()
        self._drag_y = event.y_root - self.winfo_y()

    def _on_drag(self, event: tk.Event) -> None:
        new_x = event.x_root - self._drag_x
        new_y = event.y_root - self._drag_y
        tk.Tk.geometry(self, f"+{new_x}+{new_y}")

    def _minimize_window(self) -> None:
        self.overrideredirect(False)
        self.iconify()
        self.bind("<Map>", self._restore_borderless)

    def _restore_borderless(self, _event: tk.Event = None) -> None:
        if self.state() == "normal":
            self.unbind("<Map>")
            self.overrideredirect(True)
            self.attributes("-topmost", True)
            hwnd = ctypes.windll.user32.GetParent(self.winfo_id()) or self.winfo_id()
            _apply_win11_glass_frame(hwnd)

    def _cancel_active(self) -> None:
        self._interrupt_active = False
        self._cancel_event.set()
        release_all_holds()
        self.brain.clear_goal()
        self._active_goal = ""
        self._active_plan = ""
        if self.speaker.is_speaking:
            self.speaker.stop()
        if self.state_mode == "listening":
            self._stop_listen_event.set()
        self._set_status("idle", "Stopped · F8")

    def _on_close(self) -> None:
        self.voice_mode_idx = 0
        self._cancel_event.set()
        release_all_holds()
        self._stop_listen_event.set()
        self.speaker.stop()
        self.brain.close()
        self.destroy()

    def _cycle_screen_mode(self) -> None:
        self.screen_mode_idx = (self.screen_mode_idx + 1) % len(self.screen_modes)
        mode = self.screen_modes[self.screen_mode_idx]
        labels = {"auto": "Vision: Auto", "always": "Vision: On", "off": "Vision: Off"}
        self.screen_btn.configure(text=labels[mode])

    def _get_screen_mode(self) -> str:
        return self.screen_modes[self.screen_mode_idx]

    def _get_voice_mode(self) -> str:
        return self.voice_modes[self.voice_mode_idx]

    def _idle_status_label(self) -> str:
        mode = self._get_voice_mode()
        if mode == "auto":
            return "Auto · Listening"
        if mode == "wake":
            return 'Say "Assistant"…'
        return "Ready · F8"

    def _cycle_voice_mode(self) -> None:
        was_handsfree = self._get_voice_mode() != "manual"
        self.voice_mode_idx = (self.voice_mode_idx + 1) % len(self.voice_modes)
        mode = self._get_voice_mode()
        labels = {"manual": "Mic: F8", "wake": "Mic: Wake", "auto": "Mic: Auto"}
        is_active = mode != "manual"

        self.wake_btn.configure(
            text=labels[mode],
            fg_color="#e5e5ea" if is_active else self.SURFACE_HEX,
            hover_color="#ffffff" if is_active else "#262932",
            text_color="#111216" if is_active else "#98989f",
            border_color="#e5e5ea" if is_active else self.BORDER_HEX,
        )

        if is_active and not was_handsfree:
            threading.Thread(target=self._handsfree_loop, daemon=True).start()
        elif not is_active:
            self._stop_listen_event.set()

        if self.state_mode == "idle":
            self._set_status("idle", self._idle_status_label())

    def _render_conversation(
        self,
        user_text: str,
        reply_text: str,
        actions_list: list[str],
        goal_plan: str = "",
    ) -> None:
        tb = self.chat_box._textbox
        self.chat_box.configure(state="normal")
        tb.delete("1.0", "end")
        if user_text:
            tb.insert("end", f"{user_text}\n", "prompt")
        if goal_plan:
            tb.insert("end", f"{goal_plan}\n", "meta")
        if user_text or goal_plan:
            tb.insert("end", "\n")
        if reply_text:
            tb.insert("end", reply_text, "reply")
        if actions_list:
            tail = actions_list[-4:]
            tb.insert("end", "\n\n" + " · ".join(tail), "meta")
        self.chat_box.configure(state="disabled")

    def _set_status(self, mode: str, label: str) -> None:
        self.state_mode = mode
        dot_colors = {
            "idle": "#8e8e93",
            "listening": "#64d2ff",
            "thinking": "#d1d1d6",
            "speaking": "#64d2ff",
        }
        self.dot_lbl.configure(text_color=dot_colors.get(mode, "#8e8e93"))
        self.status_lbl.configure(text=label)

    def _poll_hotkey(self) -> None:
        fg = ctypes.windll.user32.GetForegroundWindow()
        if fg and fg != self._hwnd:
            self._last_external_hwnd = fg

        is_down = bool(ctypes.windll.user32.GetAsyncKeyState(VK_F8) & 0x8000)
        if is_down and not self._f8_was_down:
            self.toggle_listen()
        self._f8_was_down = is_down
        self.after(60, self._poll_hotkey)

    def _animate_capsule(self) -> None:
        self.phase += 0.09
        # Smooth spring-like decay/attack so bars glide organically
        target = self.audio_level
        if target > self.display_level:
            self.display_level += (target - self.display_level) * 0.45
        else:
            self.display_level += (target - self.display_level) * 0.18

        frame = self.renderer.render_frame(
            mode=self.state_mode,
            level=self.display_level,
            phase=self.phase,
            bg_rgb=self.BG_RGB,
        )
        self._capsule_photo = ImageTk.PhotoImage(frame)
        self.capsule_canvas.delete("all")
        self.capsule_canvas.create_image(0, 0, anchor="nw", image=self._capsule_photo)

        self.after(33, self._animate_capsule)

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

            if (
                self._manual_listen_pending
                or self.state_mode == "listening"
                or self._mic_lock.locked()
            ):
                time.sleep(0.15)
                continue

            if self.state_mode == "idle" and not self._busy_lock.locked():
                self.after(0, lambda: self._set_status("idle", self._idle_status_label()))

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
                self.after(0, self.toggle_listen)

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
        self._interrupt_active = False
        self._cancel_event.set()
        release_all_holds()
        self.speaker.stop()
        self.brain.clear_goal()
        self._active_goal = ""
        self._active_plan = ""
        self.after(0, lambda: self._render_conversation(user_text, "Stopped.", []))
        self.after(0, lambda: self._set_status("idle", self._idle_status_label()))

    def _handle_interrupted_or_new_input(
        self,
        user_text: str,
        prev_goal: str,
        prev_plan: str,
    ) -> None:
        if _is_stop_command(user_text):
            self._finish_stop_command(user_text)
            return
        threading.Thread(
            target=self._process_command,
            args=(user_text, prev_goal, prev_plan),
            daemon=True,
        ).start()

    def toggle_listen(self) -> None:
        release_all_holds()
        if self.state_mode == "listening":
            self._stop_listen_event.set()
            return

        prev_goal, prev_plan = self._pause_for_interrupt()
        self._manual_listen_pending = True
        self._stop_listen_event.set()
        threading.Thread(
            target=self._active_listen_and_handle,
            args=(prev_goal, prev_plan),
            daemon=True,
        ).start()

    def _submit_typed_command(self) -> None:
        text = self.entry.get().strip()
        if not text:
            return
        self.entry.delete(0, "end")
        prev_goal, prev_plan = self._pause_for_interrupt()
        self._handle_interrupted_or_new_input(text, prev_goal, prev_plan)

    def _record_and_transcribe(self, max_wait_seconds: float = 6.0, quiet_fail: bool = False) -> str:
        self._stop_listen_event.clear()
        chunks: list[np.ndarray] = []
        speech_started = False
        silence_chunks = 0
        waited_chunks = 0
        max_wait_chunks = int(max_wait_seconds * 10)
        max_total_chunks = 160

        try:
            with sd.InputStream(
                samplerate=SAMPLE_RATE,
                channels=1,
                dtype="int16",
                blocksize=BLOCK_SIZE,
            ) as stream:
                ambient_vals = []
                for _ in range(2):
                    data, _ = stream.read(BLOCK_SIZE)
                    rms = float(np.sqrt(np.mean(data.astype(np.float32) ** 2)))
                    ambient_vals.append(rms)
                ambient = max(120.0, float(np.mean(ambient_vals)))
                threshold = max(240.0, min(1400.0, ambient * 2.1))

                while not self._stop_listen_event.is_set() and len(chunks) < max_total_chunks:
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
                                break
                    else:
                        chunks.append(data.copy())
                        if rms < threshold * 0.78:
                            silence_chunks += 1
                            if silence_chunks >= 7:
                                break
                        else:
                            silence_chunks = 0
        except Exception as exc:
            self.audio_level = 0.0
            if not quiet_fail:
                self.after(
                    0,
                    lambda: self._render_conversation("", f"Microphone error: {exc}", []),
                )
            return ""

        self.audio_level = 0.0
        if not speech_started or len(chunks) < 3:
            return ""

        raw_bytes = np.concatenate(chunks, axis=0).tobytes()
        audio_data = sr.AudioData(raw_bytes, SAMPLE_RATE, 2)
        try:
            return self.recognizer.recognize_google(audio_data).strip()
        except sr.UnknownValueError:
            return ""
        except sr.RequestError as exc:
            if not quiet_fail:
                self.after(
                    0,
                    lambda: self._render_conversation("", f"Speech error: {exc}", []),
                )
            return ""

    def _active_listen_and_handle(self, prev_goal: str = "", prev_plan: str = "") -> None:
        try:
            with self._mic_lock:
                self._manual_listen_pending = False
                listen_lbl = 'Listening… (add or say "stop")' if prev_goal else "Listening…"
                self.after(0, lambda: self._set_status("listening", listen_lbl))
                user_text = self._record_and_transcribe(max_wait_seconds=6.5, quiet_fail=False)
        finally:
            self._manual_listen_pending = False

        if not user_text:
            self._interrupt_active = False
            if prev_goal:
                self.brain.unfinished_goal = prev_goal
                self.brain.unfinished_plan = prev_plan
                self.after(0, lambda: self._set_status("idle", "Paused · F8 to add or resume"))
                self.after(
                    0,
                    lambda: self._render_conversation(
                        prev_goal,
                        "Paused. Tap the glass pill or press F8 to add instructions, say 'continue', or say 'stop'.",
                        [],
                        prev_plan,
                    ),
                )
            else:
                self.after(0, lambda: self._set_status("idle", self._idle_status_label()))
            return

        if _is_stop_command(user_text):
            self._finish_stop_command(user_text)
            return

        self._process_command(user_text, prev_goal, prev_plan)

    def _process_command(self, user_text: str, prev_goal: str = "", prev_plan: str = "") -> None:
        # Wait cleanly for any interrupted worker step to exit before starting the updated task
        if not self._busy_lock.acquire(timeout=15.0):
            return
        try:
            self._interrupt_active = False
            self._execute_brain_and_speak(user_text, prev_goal=prev_goal, prev_plan=prev_plan)
        finally:
            self._busy_lock.release()

    def _set_win32_ghost(self, ghost: bool) -> None:
        if not self._hwnd:
            return
        u32 = ctypes.windll.user32
        ex = u32.GetWindowLongPtrW(self._hwnd, -20)
        if ghost:
            # Click-through + 0 alpha without ShowWindow toggling so games never lose focus/pause
            u32.SetWindowLongPtrW(self._hwnd, -20, ex | 0x00080000 | 0x00000020)
            u32.SetLayeredWindowAttributes(self._hwnd, 0, 0, 2)
        else:
            u32.SetWindowLongPtrW(self._hwnd, -20, (ex | 0x00080000) & ~0x00000020)
            u32.SetLayeredWindowAttributes(self._hwnd, 0, 242, 2)

    def _hide_for_screenshot(self) -> None:
        self._set_win32_ghost(True)
        time.sleep(0.02)

    def _restore_after_screenshot(self) -> None:
        self._set_win32_ghost(False)

    def _hide_for_actions(self) -> None:
        self._set_win32_ghost(True)
        if self._last_external_hwnd:
            focus_hwnd(self._last_external_hwnd)
        time.sleep(0.03)

    def _restore_after_actions(self) -> None:
        self._set_win32_ghost(False)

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
            instant = _match_instant_command(user_text)
            if instant is not None:
                inst_reply, inst_actions = instant
                if self._last_external_hwnd:
                    focus_hwnd(self._last_external_hwnd)
                logs = run_actions(inst_actions, cancel_event=self._cancel_event)
                self.after(0, lambda: self._render_conversation(user_text, inst_reply, logs))
                self.after(0, lambda: self._set_status("idle", self._idle_status_label()))
                return

        all_action_logs: list[str] = []
        last_step_summary = ""
        active_plan = prev_plan
        reply = "Done."

        for step_idx in range(1, MAX_AGENT_STEPS + 1):
            if self._cancel_event.is_set():
                release_all_holds()
                return

            status_txt = "Thinking…" if step_idx == 1 else f"Step {step_idx} · Working…"
            self.after(0, lambda s=status_txt: self._set_status("thinking", s))
            if step_idx == 1:
                self.after(
                    0,
                    lambda g=running_goal, gp=active_plan: self._render_conversation(
                        g, "Thinking…", [], gp
                    ),
                )

            screen_mode = self._get_screen_mode()
            if step_idx == 1:
                result = self.brain.ask(
                    user_text,
                    screen_mode=screen_mode,
                    before_capture=self._hide_for_screenshot,
                    after_capture=self._restore_after_screenshot,
                    prev_goal=prev_goal,
                    prev_plan=prev_plan,
                    force_screen=False,
                )
                running_goal = result.get("effective_goal") or running_goal
                self._active_goal = running_goal
            else:
                result = self.brain.ask(
                    running_goal,
                    screen_mode=screen_mode,
                    before_capture=self._hide_for_screenshot,
                    after_capture=self._restore_after_screenshot,
                    last_step_summary=last_step_summary,
                    active_plan=active_plan,
                    force_screen=(screen_mode != "off"),
                )

            reply = result["reply"]
            actions = result["actions"]
            active_plan = result.get("goal_plan", "") or active_plan
            self._active_plan = active_plan
            is_done = result.get("done", True)

            if self._cancel_event.is_set():
                release_all_holds()
                return

            step_logs: list[str] = []
            opened_menu = False
            if actions:
                needs_ghost = any(
                    (a.get("type") or "").lower() in ("click", "drag")
                    and int(a.get("x_1000", -1)) >= 0
                    for a in actions
                )
                opened_menu = needs_ghost or any(
                    (a.get("type") or "").lower() == "open"
                    or (
                        (a.get("type") or "").lower() == "keys"
                        and str(a.get("keys", "")).lower() in ("e", "esc", "escape")
                    )
                    for a in actions
                )
                if self._last_external_hwnd:
                    focus_hwnd(self._last_external_hwnd)
                if needs_ghost:
                    self._hide_for_actions()
                try:
                    step_logs = run_actions(actions, cancel_event=self._cancel_event)
                except Exception as exc:
                    step_logs = [f"Action error: {exc}"]
                    is_done = True
                finally:
                    if needs_ghost:
                        self._restore_after_actions()

            if self._cancel_event.is_set():
                release_all_holds()
                return

            all_action_logs.extend(step_logs)
            self.after(
                0,
                lambda g=running_goal, r=reply, logs=list(all_action_logs), gp=active_plan: self._render_conversation(
                    g, r, logs, gp
                ),
            )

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

        if self._cancel_event.is_set() or self._interrupt_active:
            return

        self.after(
            0,
            lambda g=running_goal, r=reply, logs=list(all_action_logs), gp=active_plan: self._render_conversation(
                g, r, logs, gp
            ),
        )
        self.after(0, lambda: self._set_status("speaking", "Speaking…"))

        def _speak_async() -> None:
            def _set_lvl(val: float) -> None:
                self.audio_level = val

            self.speaker.speak(reply, on_level=_set_lvl)
            if not self._interrupt_active and self.state_mode == "speaking":
                self.after(0, lambda: self._set_status("idle", self._idle_status_label()))

        if not self._cancel_event.is_set():
            threading.Thread(target=_speak_async, daemon=True).start()
        elif not self._interrupt_active and self.state_mode != "listening":
            self.after(0, lambda: self._set_status("idle", self._idle_status_label()))


def main() -> None:
    enable_dpi_awareness()
    mutex = _ensure_single_instance()
    if mutex is None:
        sys.exit(0)
    app = GlassAssistantWindow()
    app.mainloop()


if __name__ == "__main__":
    main()
