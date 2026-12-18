"""Background Windows mouse activity recorder & adaptive 8-axis AI sensitivity profiler.

Uses event-driven Win32 Raw Input (WM_INPUT + RIDEV_INPUTSINK) with
microsecond-precision timestamps (perf_counter_ns) to capture every hardware
mouse packet (125 Hz to 8000 Hz+) even inside full-screen games, plus a
Windows System Tray icon and built-in tkinter GUI.

Open the AI Sensitivity Companion window:
  python tracker/mouse_tracker.py

Run silently in background (used by Windows Startup):
  pythonw tracker/mouse_tracker.py --headless
"""

import argparse
import ctypes
from ctypes import wintypes
import json
import math
from pathlib import Path
import signal
import sys
import threading
import time

import pystray
from PIL import Image, ImageDraw

user32 = ctypes.windll.user32
kernel32 = ctypes.windll.kernel32
shell32 = ctypes.windll.shell32

LRESULT = ctypes.c_ssize_t
WPARAM = ctypes.c_size_t
LPARAM = ctypes.c_ssize_t
WNDPROC = ctypes.WINFUNCTYPE(LRESULT, wintypes.HWND, wintypes.UINT, WPARAM, LPARAM)

user32.DefWindowProcW.argtypes = [wintypes.HWND, wintypes.UINT, WPARAM, LPARAM]
user32.DefWindowProcW.restype = LRESULT
user32.GetRawInputData.argtypes = [wintypes.HANDLE, wintypes.UINT, ctypes.c_void_p, ctypes.POINTER(wintypes.UINT), wintypes.UINT]
user32.GetRawInputData.restype = wintypes.UINT
user32.LoadIconW.argtypes = [wintypes.HINSTANCE, ctypes.c_void_p]
user32.LoadIconW.restype = wintypes.HICON

WM_INPUT = 0x00FF
WM_TIMER = 0x0113
WM_DESTROY = 0x0002
WM_COMMAND = 0x0111
WM_USER = 0x0400
WM_TRAYICON = WM_USER + 1
WM_LBUTTONUP = 0x0202
WM_RBUTTONUP = 0x0205
WM_LBUTTONDBLCLK = 0x0203

RIDEV_INPUTSINK = 0x00000100
RIM_TYPEMOUSE = 0
RID_INPUT = 0x10000003
RI_MOUSE_LEFT_BUTTON_DOWN = 0x0001
RI_MOUSE_LEFT_BUTTON_UP = 0x0002
RI_MOUSE_RIGHT_BUTTON_DOWN = 0x0004
RI_MOUSE_RIGHT_BUTTON_UP = 0x0008

NIM_ADD = 0x00000000
NIM_DELETE = 0x00000002
NIF_MESSAGE = 0x00000001
NIF_ICON = 0x00000002
NIF_TIP = 0x00000004
IDI_APPLICATION = 32512
MF_STRING = 0x00000000
TPM_BOTTOMALIGN = 0x0020
TPM_LEFTALIGN = 0x0000
ID_TRAY_OPEN = 1001
ID_TRAY_EXIT = 1002

SECTORS = ["E", "NE", "N", "NW", "W", "SW", "S", "SE"]
GAME_SPECS = {
    "valorant": {"name": "Valorant", "yaw": 0.07, "decimals": 3, "unit": ""},
    "cs2": {"name": "CS2 / Source", "yaw": 0.022, "decimals": 2, "unit": ""},
    "apex": {"name": "Apex Legends", "yaw": 0.022, "decimals": 2, "unit": ""},
    "overwatch": {"name": "Overwatch 2", "yaw": 0.0066, "decimals": 2, "unit": ""},
    "fortnite": {"name": "Fortnite (%)", "yaw": 0.005555, "decimals": 1, "unit": "%"},
}


class WNDCLASSEXW(ctypes.Structure):
    _fields_ = [
        ("cbSize", wintypes.UINT),
        ("style", wintypes.UINT),
        ("lpfnWndProc", WNDPROC),
        ("cbClsExtra", ctypes.c_int),
        ("cbWndExtra", ctypes.c_int),
        ("hInstance", wintypes.HINSTANCE),
        ("hIcon", wintypes.HICON),
        ("hCursor", wintypes.HANDLE),
        ("hbrBackground", wintypes.HBRUSH),
        ("lpszMenuName", wintypes.LPCWSTR),
        ("lpszClassName", wintypes.LPCWSTR),
        ("hIconSm", wintypes.HICON),
    ]


class RAWINPUTDEVICE(ctypes.Structure):
    _fields_ = [
        ("usUsagePage", wintypes.USHORT),
        ("usUsage", wintypes.USHORT),
        ("dwFlags", wintypes.DWORD),
        ("hwndTarget", wintypes.HWND),
    ]


class RAWINPUTHEADER(ctypes.Structure):
    _fields_ = [
        ("dwType", wintypes.DWORD),
        ("dwSize", wintypes.DWORD),
        ("hDevice", wintypes.HANDLE),
        ("wParam", WPARAM),
    ]


class _RAWMOUSE_BUTTONS(ctypes.Structure):
    _fields_ = [
        ("usButtonFlags", wintypes.USHORT),
        ("usButtonData", wintypes.USHORT),
    ]


class _RAWMOUSE_UNION(ctypes.Union):
    _anonymous_ = ("buttons",)
    _fields_ = [
        ("ulButtons", wintypes.ULONG),
        ("buttons", _RAWMOUSE_BUTTONS),
    ]


class RAWMOUSE(ctypes.Structure):
    _anonymous_ = ("_u",)
    _fields_ = [
        ("usFlags", wintypes.USHORT),
        ("_u", _RAWMOUSE_UNION),
        ("ulRawButtons", wintypes.ULONG),
        ("lLastX", wintypes.LONG),
        ("lLastY", wintypes.LONG),
        ("ulExtraInformation", wintypes.ULONG),
    ]


class RAWINPUT(ctypes.Structure):
    _fields_ = [
        ("header", RAWINPUTHEADER),
        ("mouse", RAWMOUSE),
    ]


class NOTIFYICONDATAW(ctypes.Structure):
    _fields_ = [
        ("cbSize", wintypes.DWORD),
        ("hWnd", wintypes.HWND),
        ("uID", wintypes.UINT),
        ("uFlags", wintypes.UINT),
        ("uCallbackMessage", wintypes.UINT),
        ("hIcon", wintypes.HICON),
        ("szTip", wintypes.WCHAR * 128),
    ]


class POINT(ctypes.Structure):
    _fields_ = [("x", wintypes.LONG), ("y", wintypes.LONG)]


def clamp(val: float, lo: float, hi: float) -> float:
    return max(lo, min(hi, val))


def angle_to_sector(dx: float, dy: float) -> str:
    deg = math.degrees(math.atan2(-dy, dx))
    norm = (deg % 360 + 360) % 360
    return SECTORS[round(norm / 45) % 8]


def sens_to_cm360(game: str, dpi: float, sens: float) -> float:
    yaw = GAME_SPECS.get(game, GAME_SPECS["valorant"])["yaw"]
    counts_per_360 = 360.0 / (max(0.001, sens) * yaw)
    return (counts_per_360 / max(50.0, dpi)) * 2.54


def cm360_to_sens(game: str, dpi: float, cm360: float) -> float:
    yaw = GAME_SPECS.get(game, GAME_SPECS["valorant"])["yaw"]
    counts_per_360 = (max(3.0, cm360) / 2.54) * max(50.0, dpi)
    return (360.0 / counts_per_360) / yaw


def format_game_sens(game: str, sens: float) -> str:
    spec = GAME_SPECS.get(game, GAME_SPECS["valorant"])
    return f"{sens:.{spec['decimals']}f}{spec['unit']}"


def build_ai_profile(stats: dict, game: str, dpi: float, sens: float) -> dict:
    """Adaptive AI model inferring global + 8-axis sensitivity from flick-correction telemetry."""
    pairs = stats["flick_pairs"]
    sector_biases: dict[str, list[float]] = {k: [] for k in SECTORS}
    all_biases: list[float] = []
    jitters: list[float] = []

    for p in pairs:
        sector_biases[p["sector"]].append(p["bias"])
        all_biases.append(p["bias"])
        jitters.append(p.get("jitter", 0.0))

    global_bias = sum(all_biases) / len(all_biases) if all_biases else 0.0
    avg_jitter = sum(jitters) / len(jitters) if jitters else 0.0

    # Combine ballistic overshoot/undershoot bias with settle micro-jitter penalty
    jitter_penalty = clamp((avg_jitter - 1.5) * 0.025, 0.0, 0.12) if avg_jitter > 1.5 else 0.0
    cm_multiplier = clamp(1.0 + global_bias * 0.78 + jitter_penalty, 0.65, 1.55)

    current_cm = sens_to_cm360(game, dpi, sens)
    recommended_cm = clamp(current_cm * cm_multiplier, 8.0, 110.0)
    recommended_sens = cm360_to_sens(game, dpi, recommended_cm)

    game_sensitivities = {
        key: format_game_sens(key, cm360_to_sens(key, dpi, recommended_cm))
        for key in GAME_SPECS
    }

    raw_mults = {}
    for sec in SECTORS:
        b_list = sector_biases[sec]
        b = (sum(b_list) / len(b_list)) if b_list else global_bias
        raw_mults[sec] = clamp(1.0 / (1.0 + b * 0.78), 0.72, 1.38)

    avg_mult = sum(raw_mults.values()) / len(raw_mults)
    axis_multipliers = {
        sec: round(clamp(val / avg_mult, 0.75, 1.35), 3)
        for sec, val in raw_mults.items()
    }

    confidence = "High" if len(pairs) >= 20 else "Medium" if len(pairs) >= 8 else "Low"
    sens_change_pct = ((recommended_sens - sens) / max(0.001, sens)) * 100.0

    if not pairs:
        diagnosis = "Move your mouse naturally or play a match; the AI learns from your flick-and-settle corrections."
    elif global_bias > 0.05:
        diagnosis = f"Overshooting by +{global_bias * 100:.1f}% on average — lowering sensitivity by {abs(sens_change_pct):.1f}% will tighten stops."
    elif global_bias < -0.05:
        diagnosis = f"Undershooting by {global_bias * 100:.1f}% on average — raising sensitivity by {abs(sens_change_pct):.1f}% will speed up acquisition."
    else:
        diagnosis = f"Balanced flick gain ({global_bias * 100:+.1f}% bias). Fine-tuned 8-axis multipliers are ready."

    return {
        "game": game,
        "dpi": dpi,
        "current_sens": sens,
        "current_cm360": round(current_cm, 2),
        "recommended_sens": round(recommended_sens, 3),
        "recommended_cm360": round(recommended_cm, 2),
        "sens_change_pct": round(sens_change_pct, 1),
        "global_overshoot_bias_pct": round(global_bias * 100.0, 1),
        "confidence": confidence,
        "flick_correction_pairs": len(pairs),
        "axis_multipliers": axis_multipliers,
        "game_sensitivities": game_sensitivities,
        "diagnosis": diagnosis,
    }


def summarize_session(log_path: Path, summary_path: Path, stats: dict, game: str, dpi: float, sens: float) -> dict:
    total_dist = stats["total_distance_px"]
    duration_s = max(0.001, stats["end_time"] - stats["start_time"])
    profile = build_ai_profile(stats, game, dpi, sens)

    summary = {
        "session_log": str(log_path),
        "duration_sec": round(duration_s, 2),
        "samples_logged": stats["events_logged"],
        "left_clicks": stats["left_clicks"],
        "right_clicks": stats["right_clicks"],
        "total_distance_px": round(total_dist, 1),
        "avg_speed_px_per_sec": round(total_dist / duration_s, 1),
        "peak_speed_px_per_sec": round(stats["peak_speed"], 1),
        "flicks_detected": stats["flicks_detected"],
        "direction_counts": stats["direction_counts"],
        "flick_pairs": stats["flick_pairs"][-200:],
        "sensitivity_profile": profile,
    }
    summary_path.write_text(json.dumps(summary, indent=2), encoding="utf-8")
    return summary


class MouseTrackerEngine:
    def __init__(self, hz: int, out_dir: Path, game: str, dpi: float, sens: float):
        self.hz = hz
        self.out_dir = out_dir
        self.game = game
        self.dpi = dpi
        self.sens = sens
        self.paused = False
        self.stop_event = threading.Event()

        self.out_dir.mkdir(parents=True, exist_ok=True)
        stamp = time.strftime("%Y%m%d_%H%M%S")
        self.log_path = self.out_dir / f"mouse_{stamp}.jsonl"
        self.summary_path = self.out_dir / f"summary_{stamp}.json"
        self.latest_path = self.out_dir / "summary_latest.json"
        self.settings_path = self.out_dir / "settings.json"

        if self.settings_path.exists():
            try:
                saved = json.loads(self.settings_path.read_text(encoding="utf-8"))
                if saved.get("game") in GAME_SPECS:
                    self.game = saved["game"]
                if isinstance(saved.get("dpi"), (int, float)) and saved["dpi"] >= 50:
                    self.dpi = float(saved["dpi"])
                if isinstance(saved.get("sens"), (int, float)) and saved["sens"] >= 0.01:
                    self.sens = float(saved["sens"])
            except Exception:
                pass

        now = time.perf_counter()
        self.stats = {
            "start_time": now,
            "end_time": now,
            "events_logged": 0,
            "left_clicks": 0,
            "right_clicks": 0,
            "total_distance_px": 0.0,
            "peak_speed": 0.0,
            "flicks_detected": 0,
            "direction_counts": {k: 0 for k in SECTORS},
            "flick_pairs": [],
        }

        # Seed flick_pairs from previous background session if available
        if self.latest_path.exists():
            try:
                prev = json.loads(self.latest_path.read_text(encoding="utf-8"))
                if isinstance(prev.get("flick_pairs"), list):
                    self.stats["flick_pairs"] = prev["flick_pairs"][-200:]
            except Exception:
                pass

    def save_settings(self) -> None:
        try:
            self.settings_path.write_text(
                json.dumps({"game": self.game, "dpi": self.dpi, "sens": self.sens}, indent=2),
                encoding="utf-8",
            )
        except Exception:
            pass

    def get_profile(self) -> dict:
        return build_ai_profile(self.stats, self.game, self.dpi, self.sens)

    def run(self, duration: float | None = None, show_tray: bool = False, on_open_gui=None) -> dict:
        start_ns = time.perf_counter_ns()
        start_time = start_ns / 1e9
        self.stats["start_time"] = start_time
        prev_ns = start_ns
        last_flush = start_time

        in_flick = False
        flick_dx = 0.0
        flick_dy = 0.0
        last_move_time = start_time
        settling = False
        settle_start = 0.0
        corr_dx = 0.0
        corr_dy = 0.0
        reversals = 0
        prev_cdx = 0.0
        prev_cdy = 0.0

        def finalize_settle():
            nonlocal settling, corr_dx, corr_dy, flick_dx, flick_dy, reversals, prev_cdx, prev_cdy
            if not settling:
                return
            f_sq = flick_dx * flick_dx + flick_dy * flick_dy
            if f_sq >= 625:
                bias = clamp(-(flick_dx * corr_dx + flick_dy * corr_dy) / f_sq, -0.5, 0.5)
                self.stats["flick_pairs"].append({
                    "sector": angle_to_sector(flick_dx, flick_dy),
                    "bias": round(bias, 4),
                    "jitter": reversals,
                    "fdx": round(flick_dx, 1),
                    "fdy": round(flick_dy, 1),
                    "cdx": round(corr_dx, 1),
                    "cdy": round(corr_dy, 1),
                })
            settling = False
            flick_dx = flick_dy = corr_dx = corr_dy = prev_cdx = prev_cdy = 0.0
            reversals = 0

        def start_settle(now: float):
            nonlocal in_flick, flick_dx, flick_dy, settling, settle_start, corr_dx, corr_dy, reversals, prev_cdx, prev_cdy
            in_flick = False
            if math.hypot(flick_dx, flick_dy) >= 18:
                sector = angle_to_sector(flick_dx, flick_dy)
                self.stats["flicks_detected"] += 1
                self.stats["direction_counts"][sector] += 1
                settling = True
                settle_start = now
                corr_dx = corr_dy = prev_cdx = prev_cdy = 0.0
                reversals = 0
            else:
                flick_dx = flick_dy = 0.0

        raw_buf = (ctypes.c_ubyte * 128)()
        hdr_size = ctypes.sizeof(RAWINPUTHEADER)

        with self.log_path.open("w", encoding="utf-8") as fp:
            def wnd_proc(hwnd, msg, wparam, lparam):
                nonlocal prev_ns, last_flush, in_flick, flick_dx, flick_dy, last_move_time
                nonlocal settling, settle_start, corr_dx, corr_dy, reversals, prev_cdx, prev_cdy

                if msg == WM_INPUT and not self.paused:
                    now_ns = time.perf_counter_ns()
                    now = now_ns / 1e9
                    dt = max(1e-6, (now_ns - prev_ns) / 1e9)
                    t_us = round((now_ns - start_ns) / 1000.0, 1)

                    sz = wintypes.UINT(128)
                    if user32.GetRawInputData(wintypes.HANDLE(lparam), RID_INPUT, raw_buf, ctypes.byref(sz), hdr_size) != 0xFFFFFFFF:
                        ri = RAWINPUT.from_buffer_copy(raw_buf)
                        if ri.header.dwType == RIM_TYPEMOUSE:
                            dx = ri.mouse.lLastX
                            dy = ri.mouse.lLastY
                            bflags = ri.mouse.usButtonFlags

                            if settling and (now - settle_start) > 0.35:
                                finalize_settle()

                            if dx != 0 or dy != 0:
                                last_move_time = now
                                dist = math.hypot(dx, dy)
                                speed = dist / dt
                                self.stats["total_distance_px"] += dist
                                if speed > self.stats["peak_speed"]:
                                    self.stats["peak_speed"] = speed

                                if speed > 450:
                                    if settling:
                                        finalize_settle()
                                    in_flick = True
                                    flick_dx += dx
                                    flick_dy += dy
                                elif in_flick and speed < 220:
                                    start_settle(now)
                                elif settling:
                                    if prev_cdx * dx + prev_cdy * dy < 0:
                                        reversals += 1
                                    prev_cdx, prev_cdy = dx, dy
                                    corr_dx += dx
                                    corr_dy += dy

                                fp.write(json.dumps({"t_us": t_us, "ev": "move", "dx": dx, "dy": dy}) + "\n")
                                self.stats["events_logged"] += 1

                            if bflags & RI_MOUSE_LEFT_BUTTON_DOWN:
                                self.stats["left_clicks"] += 1
                                if in_flick:
                                    start_settle(now)
                                finalize_settle()
                                fp.write(json.dumps({"t_us": t_us, "ev": "left_down"}) + "\n")
                                self.stats["events_logged"] += 1
                            elif bflags & RI_MOUSE_LEFT_BUTTON_UP:
                                fp.write(json.dumps({"t_us": t_us, "ev": "left_up"}) + "\n")
                                self.stats["events_logged"] += 1

                            if bflags & RI_MOUSE_RIGHT_BUTTON_DOWN:
                                self.stats["right_clicks"] += 1
                                fp.write(json.dumps({"t_us": t_us, "ev": "right_down"}) + "\n")
                                self.stats["events_logged"] += 1
                            elif bflags & RI_MOUSE_RIGHT_BUTTON_UP:
                                fp.write(json.dumps({"t_us": t_us, "ev": "right_up"}) + "\n")
                                self.stats["events_logged"] += 1

                            prev_ns = now_ns
                    return 0

                if msg == WM_TRAYICON:
                    if lparam in (WM_LBUTTONUP, WM_LBUTTONDBLCLK):
                        if on_open_gui:
                            on_open_gui()
                            user32.PostQuitMessage(0)
                    elif lparam == WM_RBUTTONUP:
                        menu = user32.CreatePopupMenu()
                        user32.AppendMenuW(menu, MF_STRING, ID_TRAY_OPEN, "Open Sensitivity Companion")
                        user32.AppendMenuW(menu, MF_STRING, ID_TRAY_EXIT, "Exit Tracker")
                        pt = POINT()
                        user32.GetCursorPos(ctypes.byref(pt))
                        user32.SetForegroundWindow(hwnd)
                        user32.TrackPopupMenu(menu, TPM_LEFTALIGN | TPM_BOTTOMALIGN, pt.x, pt.y, 0, hwnd, None)
                        user32.DestroyMenu(menu)
                    return 0

                if msg == WM_COMMAND:
                    cmd_id = wparam & 0xFFFF
                    if cmd_id == ID_TRAY_OPEN and on_open_gui:
                        on_open_gui()
                        user32.PostQuitMessage(0)
                    elif cmd_id == ID_TRAY_EXIT:
                        self.stop_event.set()
                        user32.PostQuitMessage(0)
                    return 0

                if msg == WM_TIMER:
                    now = time.perf_counter_ns() / 1e9
                    if in_flick and (now - last_move_time) > 0.05:
                        start_settle(now)
                    if settling and (now - settle_start) > 0.35:
                        finalize_settle()
                    if self.stop_event.is_set() or (duration is not None and (now - start_time) >= duration):
                        user32.PostQuitMessage(0)
                        return 0
                    if (now - last_flush) >= 15.0:
                        fp.flush()
                        self.stats["end_time"] = now
                        summarize_session(self.log_path, self.summary_path, self.stats, self.game, self.dpi, self.sens)
                        summarize_session(self.log_path, self.latest_path, self.stats, self.game, self.dpi, self.sens)
                        last_flush = now
                    return 0

                if msg == WM_DESTROY:
                    user32.PostQuitMessage(0)
                    return 0

                return user32.DefWindowProcW(hwnd, msg, wparam, lparam)

            proc = WNDPROC(wnd_proc)
            hinst = kernel32.GetModuleHandleW(None)
            cls_name = f"AimCalibrateRawInput_{threading.get_ident()}"
            wc = WNDCLASSEXW(
                cbSize=ctypes.sizeof(WNDCLASSEXW),
                style=0,
                lpfnWndProc=proc,
                cbClsExtra=0,
                cbWndExtra=0,
                hInstance=hinst,
                hIcon=None,
                hCursor=None,
                hbrBackground=None,
                lpszMenuName=None,
                lpszClassName=cls_name,
                hIconSm=None,
            )
            user32.RegisterClassExW(ctypes.byref(wc))
            hwnd = user32.CreateWindowExW(0, cls_name, "AimCalibrateRaw", 0, 0, 0, 0, 0, None, None, hinst, None)

            nid = None
            if show_tray:
                shell32.Shell_NotifyIconW.argtypes = [wintypes.DWORD, ctypes.POINTER(NOTIFYICONDATAW)]
                shell32.Shell_NotifyIconW.restype = wintypes.BOOL
                user32.LoadIconW.argtypes = [wintypes.HINSTANCE, ctypes.c_void_p]
                user32.LoadIconW.restype = wintypes.HICON
                hicon = user32.LoadIconW(hinst, 1) or user32.LoadIconW(None, IDI_APPLICATION)
                nid = NOTIFYICONDATAW(
                    cbSize=ctypes.sizeof(NOTIFYICONDATAW),
                    hWnd=hwnd,
                    uID=1,
                    uFlags=NIF_MESSAGE | NIF_ICON | NIF_TIP,
                    uCallbackMessage=WM_TRAYICON,
                    hIcon=hicon,
                    szTip="AimCalibrate AI Tracker (Running)",
                )
                shell32.Shell_NotifyIconW(NIM_ADD, ctypes.byref(nid))

            rid = RAWINPUTDEVICE(usUsagePage=0x01, usUsage=0x02, dwFlags=RIDEV_INPUTSINK, hwndTarget=hwnd)
            user32.RegisterRawInputDevices(ctypes.byref(rid), 1, ctypes.sizeof(rid))
            user32.SetTimer(hwnd, 1, 100, None)

            msg_struct = wintypes.MSG()
            while user32.GetMessageW(ctypes.byref(msg_struct), None, 0, 0) > 0:
                user32.TranslateMessage(ctypes.byref(msg_struct))
                user32.DispatchMessageW(ctypes.byref(msg_struct))

            if nid is not None:
                shell32.Shell_NotifyIconW(NIM_DELETE, ctypes.byref(nid))
            user32.KillTimer(hwnd, 1)
            user32.DestroyWindow(hwnd)
            user32.UnregisterClassW(cls_name, hinst)

        finalize_settle()
        self.stats["end_time"] = time.perf_counter_ns() / 1e9
        summary = summarize_session(self.log_path, self.summary_path, self.stats, self.game, self.dpi, self.sens)
        summarize_session(self.log_path, self.latest_path, self.stats, self.game, self.dpi, self.sens)
        return summary


def launch_gui(engine: MouseTrackerEngine) -> None:
    import tkinter as tk
    from tkinter import ttk

    root = tk.Tk()
    root.title("AimCalibrate — AI Background Sensitivity Companion")
    root.geometry("700x690")
    root.configure(bg="#f4f7fb")
    root.resizable(False, False)

    style = ttk.Style()
    style.theme_use("clam")
    style.configure("TFrame", background="#f4f7fb")
    style.configure("Card.TFrame", background="#ffffff", relief="solid", borderwidth=1)
    style.configure("Title.TLabel", background="#f4f7fb", foreground="#0f172a", font=("Segoe UI", 14, "bold"))
    style.configure("Sub.TLabel", background="#f4f7fb", foreground="#475569", font=("Segoe UI", 9))
    style.configure("CardTitle.TLabel", background="#ffffff", foreground="#0f172a", font=("Segoe UI", 10, "bold"))
    style.configure("CardText.TLabel", background="#ffffff", foreground="#475569", font=("Segoe UI", 9))
    style.configure("BigVal.TLabel", background="#ffffff", foreground="#0284c7", font=("Consolas", 14, "bold"))

    thread = threading.Thread(target=engine.run, daemon=True)
    thread.start()

    main = ttk.Frame(root, padding=16)
    main.pack(fill="both", expand=True)

    # Header
    hdr = ttk.Frame(main)
    hdr.pack(fill="x", pady=(0, 12))
    ttk.Label(hdr, text="AimCalibrate AI Companion", style="Title.TLabel").pack(side="left")
    status_lbl = ttk.Label(hdr, text="● Tracking Active", style="Sub.TLabel", foreground="#059669")
    status_lbl.pack(side="right")

    # Setup Bar
    setup_card = ttk.Frame(main, style="Card.TFrame", padding=12)
    setup_card.pack(fill="x", pady=(0, 12))

    game_var = tk.StringVar(value=engine.game)
    dpi_var = tk.StringVar(value=str(int(engine.dpi)))
    sens_var = tk.StringVar(value=str(engine.sens))

    ttk.Label(setup_card, text="Base Game:", style="CardText.TLabel").grid(row=0, column=0, padx=(0, 6))
    game_cb = ttk.Combobox(setup_card, textvariable=game_var, values=list(GAME_SPECS.keys()), state="readonly", width=11)
    game_cb.grid(row=0, column=1, padx=(0, 14))

    ttk.Label(setup_card, text="DPI:", style="CardText.TLabel").grid(row=0, column=2, padx=(0, 6))
    dpi_entry = ttk.Entry(setup_card, textvariable=dpi_var, width=8)
    dpi_entry.grid(row=0, column=3, padx=(0, 14))

    ttk.Label(setup_card, text="Current Sens:", style="CardText.TLabel").grid(row=0, column=4, padx=(0, 6))
    sens_entry = ttk.Entry(setup_card, textvariable=sens_var, width=8)
    sens_entry.grid(row=0, column=5)

    def sync_inputs(*_):
        engine.game = game_var.get()
        try:
            engine.dpi = max(50.0, float(dpi_var.get()))
        except ValueError:
            pass
        try:
            engine.sens = max(0.01, float(sens_var.get()))
        except ValueError:
            pass
        engine.save_settings()

    game_var.trace_add("write", sync_inputs)
    dpi_var.trace_add("write", sync_inputs)
    sens_var.trace_add("write", sync_inputs)

    # Best Sensitivity for Each Game
    games_card = ttk.Frame(main, style="Card.TFrame", padding=12)
    games_card.pack(fill="x", pady=(0, 12))
    ttk.Label(games_card, text="AI Recommended Sensitivity Per Game", style="CardTitle.TLabel").pack(anchor="w", pady=(0, 8))

    games_grid = ttk.Frame(games_card, style="Card.TFrame")
    games_grid.configure(relief="flat", borderwidth=0)
    games_grid.pack(fill="x")

    game_labels: dict[str, ttk.Label] = {}
    for idx, (g_key, spec) in enumerate(GAME_SPECS.items()):
        col = idx % 3
        row = idx // 3
        cell = ttk.Frame(games_grid, style="Card.TFrame", padding=8)
        cell.grid(row=row, column=col, sticky="nsew", padx=4, pady=4)
        games_grid.columnconfigure(col, weight=1)
        ttk.Label(cell, text=spec["name"], style="CardText.TLabel").pack(anchor="w")
        val_lbl = ttk.Label(cell, text="--", style="BigVal.TLabel")
        val_lbl.pack(anchor="w")
        game_labels[g_key] = val_lbl

    cm_cell = ttk.Frame(games_grid, style="Card.TFrame", padding=8)
    cm_cell.grid(row=1, column=2, sticky="nsew", padx=4, pady=4)
    ttk.Label(cm_cell, text="Physical 360°", style="CardText.TLabel").pack(anchor="w")
    cm_lbl = ttk.Label(cm_cell, text="-- cm", style="BigVal.TLabel")
    cm_lbl.pack(anchor="w")

    # AI Diagnosis & 8-Axis Multipliers
    diag_card = ttk.Frame(main, style="Card.TFrame", padding=12)
    diag_card.pack(fill="both", expand=True, pady=(0, 12))

    diag_hdr = ttk.Frame(diag_card, style="Card.TFrame")
    diag_hdr.configure(relief="flat", borderwidth=0)
    diag_hdr.pack(fill="x", pady=(0, 6))
    ttk.Label(diag_hdr, text="AI Analysis & 8-Axis Profile", style="CardTitle.TLabel").pack(side="left")
    conf_lbl = ttk.Label(diag_hdr, text="Confidence: Low (0 flicks)", style="CardText.TLabel")
    conf_lbl.pack(side="right")

    diag_lbl = ttk.Label(diag_card, text="", style="CardText.TLabel", wraplength=630)
    diag_lbl.pack(anchor="w", pady=(0, 8))

    axes_lbl = ttk.Label(diag_card, text="", style="CardText.TLabel", font=("Consolas", 9))
    axes_lbl.pack(anchor="w", pady=(0, 8))

    pov_canvas = tk.Canvas(diag_card, width=630, height=140, bg="#f8fbff", highlightthickness=1, highlightbackground="#cbd5e1")
    pov_canvas.pack(fill="x")

    # Controls
    btn_row = ttk.Frame(main)
    btn_row.pack(fill="x")

    def toggle_pause():
        engine.paused = not engine.paused
        pause_btn.config(text="Resume Tracking" if engine.paused else "Pause Tracking")
        status_lbl.config(
            text="⏸ Paused" if engine.paused else "● Tracking Active",
            foreground="#d97706" if engine.paused else "#059669",
        )

    pause_btn = ttk.Button(btn_row, text="Pause Tracking", command=toggle_pause)
    pause_btn.pack(side="left")

    def on_close():
        engine.stop_event.set()
        root.destroy()

    ttk.Button(btn_row, text="Hide to Tray", command=on_close).pack(side="left", padx=8)

    root.protocol("WM_DELETE_WINDOW", on_close)

    def refresh():
        p = engine.get_profile()
        for g_key, lbl in game_labels.items():
            lbl.config(text=p["game_sensitivities"][g_key])
        cm_lbl.config(text=f"{p['recommended_cm360']} cm")
        conf_lbl.config(text=f"Confidence: {p['confidence']} ({p['flick_correction_pairs']} flicks)")
        diag_lbl.config(text=p["diagnosis"])
        axes_str = "  ".join(f"{k}:{v:.2f}×" for k, v in p["axis_multipliers"].items())
        axes_lbl.config(text=axes_str)

        # Draw Cursor-POV recent flick & micro-correction paths
        pov_canvas.delete("all")
        cx, cy = 315, 70
        pov_canvas.create_line(cx - 300, cy, cx + 300, cy, fill="#e2e8f0")
        pov_canvas.create_line(cx, 8, cx, 132, fill="#e2e8f0")
        pov_canvas.create_text(8, 12, anchor="w", text="Cursor POV (Start → Ballistic Stop → Micro-Correction)", fill="#475569", font=("Segoe UI", 8, "bold"))
        recent = engine.stats["flick_pairs"][-12:]
        for fp_item in recent:
            fdx = fp_item.get("fdx", 0.0)
            fdy = fp_item.get("fdy", 0.0)
            cdx = fp_item.get("cdx", 0.0)
            cdy = fp_item.get("cdy", 0.0)
            mag = math.hypot(fdx, fdy) or 1.0
            scale = min(1.0, 52.0 / mag)
            ex, ey = cx + fdx * scale, cy + fdy * scale
            tx, ty = ex + cdx * scale, ey + cdy * scale
            bias = fp_item["bias"]
            col = "#d97706" if bias > 0.06 else "#0284c7" if bias < -0.06 else "#059669"
            pov_canvas.create_line(cx, cy, ex, ey, fill=col, width=2)
            pov_canvas.create_line(ex, ey, tx, ty, fill="#e11d48", width=2, dash=(2, 2))
            pov_canvas.create_oval(tx - 2.5, ty - 2.5, tx + 2.5, ty + 2.5, fill=col, outline="")
        pov_canvas.create_oval(cx - 4, cy - 4, cx + 4, cy + 4, fill="#0f172a", outline="")

        root.after(400, refresh)

    refresh()
    root.mainloop()


def create_tray_image() -> Image.Image:
    img = Image.new("RGBA", (64, 64), (0, 0, 0, 0))
    draw = ImageDraw.Draw(img)
    draw.ellipse((4, 4, 60, 60), fill=(244, 247, 251, 245), outline=(2, 132, 199, 255), width=5)
    draw.line((32, 10, 32, 22), fill=(2, 132, 199, 255), width=4)
    draw.line((32, 42, 32, 54), fill=(2, 132, 199, 255), width=4)
    draw.line((10, 32, 22, 32), fill=(2, 132, 199, 255), width=4)
    draw.line((42, 32, 54, 32), fill=(2, 132, 199, 255), width=4)
    draw.ellipse((27, 27, 37, 37), fill=(14, 165, 233, 255))
    return img


def run_tray_mode(engine: MouseTrackerEngine) -> bool:
    """Runs engine in background with a pystray System Tray icon. Returns True to open GUI."""
    open_gui_requested = threading.Event()
    engine_thread = threading.Thread(target=engine.run, daemon=True)
    engine_thread.start()

    def on_open(icon, _item=None):
        open_gui_requested.set()
        engine.stop_event.set()
        icon.stop()

    def on_exit(icon, _item=None):
        engine.stop_event.set()
        icon.stop()

    menu = pystray.Menu(
        pystray.MenuItem("Open Sensitivity Companion", on_open, default=True),
        pystray.MenuItem("Exit Tracker", on_exit),
    )
    tray_icon = pystray.Icon("AimCalibrateTracker", create_tray_image(), "AimCalibrate AI Tracker", menu)
    tray_icon.run()
    engine.stop_event.set()
    engine_thread.join(timeout=2.0)
    return open_gui_requested.is_set()


def main():
    parser = argparse.ArgumentParser(description="Background Windows mouse activity & AI sensitivity profiler")
    parser.add_argument("--hz", type=int, default=200, help="Polling rate in Hz (default: 200)")
    parser.add_argument("--duration", type=float, default=None, help="Optional duration in seconds (headless)")
    default_out = Path("D:/AimCalibrateSessions") if Path("D:/").exists() else (Path.home() / "AimCalibrateSessions")
    parser.add_argument("--out", type=Path, default=default_out, help="Output directory")
    parser.add_argument("--game", choices=list(GAME_SPECS.keys()), default="valorant", help="Base game preset")
    parser.add_argument("--dpi", type=float, default=800, help="Mouse DPI (default: 800)")
    parser.add_argument("--sens", type=float, default=0.35, help="Current in-game sensitivity (default: 0.35)")
    parser.add_argument("--headless", action="store_true", help="Run silently without GUI window")
    args = parser.parse_args()

    engine = MouseTrackerEngine(args.hz, args.out, args.game, args.dpi, args.sens)

    if args.duration is not None:
        def handle_stop(_signum, _frame):
            engine.stop_event.set()
        signal.signal(signal.SIGINT, handle_stop)
        signal.signal(signal.SIGTERM, handle_stop)
        summary = engine.run(duration=args.duration)
        print(f"Saved mouse log: {engine.log_path}")
        print(f"Saved summary:   {engine.summary_path}")
        print(json.dumps(summary["sensitivity_profile"], indent=2))
        return

    # Loop between Tray background mode and GUI window; closing the window returns to Tray
    show_gui = not args.headless
    while True:
        if show_gui:
            engine.stop_event.clear()
            launch_gui(engine)
            show_gui = False
        else:
            engine.stop_event.clear()
            if run_tray_mode(engine):
                show_gui = True
            else:
                break


if __name__ == "__main__":
    main()
