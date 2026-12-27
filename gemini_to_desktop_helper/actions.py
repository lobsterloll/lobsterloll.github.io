import ctypes
import ctypes.wintypes as wintypes
import difflib
import json
import os
import re
import subprocess
import threading
import time
import webbrowser
from pathlib import Path

import pyautogui
import uiautomation as auto

pyautogui.FAILSAFE = True
pyautogui.PAUSE = 0.05


def enable_dpi_awareness() -> None:
    try:
        ctypes.windll.shcore.SetProcessDpiAwareness(2)
    except Exception:
        try:
            ctypes.windll.user32.SetProcessDPIAware()
        except Exception:
            pass
    threading.Thread(target=_get_app_catalog, daemon=True).start()


KNOWN_FOLDERS = {
    "desktop": Path.home() / "Desktop",
    "downloads": Path.home() / "Downloads",
    "download": Path.home() / "Downloads",
    "documents": Path.home() / "Documents",
    "docs": Path.home() / "Documents",
    "pictures": Path.home() / "Pictures",
    "photos": Path.home() / "Pictures",
    "music": Path.home() / "Music",
    "videos": Path.home() / "Videos",
    "home": Path.home(),
}
for _games_dir in (Path("D:/games"), Path("C:/Games")):
    if _games_dir.exists():
        KNOWN_FOLDERS["games"] = _games_dir
        break

SYSTEM_APPS = {
    "notepad": "notepad.exe",
    "note": "notepad.exe",
    "notes": "notepad.exe",
    "calculator": "calc.exe",
    "calc": "calc.exe",
    "paint": "mspaint.exe",
    "explorer": "explorer.exe",
    "file explorer": "explorer.exe",
    "files": "explorer.exe",
    "settings": "ms-settings:",
    "task manager": "taskmgr.exe",
    "cmd": "cmd.exe",
    "command prompt": "cmd.exe",
    "powershell": "powershell.exe",
    "control panel": "control.exe",
    "snipping tool": "snippingtool.exe",
}

APP_ALIASES = {
    "btd6": "bloons td 6",
    "vscode": "visual studio code",
    "vs code": "visual studio code",
    "minecraft bedrock": "minecraft for windows",
    "ghub": "logitech g hub",
    "g hub": "logitech g hub",
    "edge": "microsoft edge",
    "store": "microsoft store",
}

# Each entry: normalized_name -> (display_name, launch_kind, launch_target)
_APP_CATALOG: dict[str, tuple[str, str, str]] | None = None
_CATALOG_LOCK = threading.Lock()


def _normalize_name(name: str) -> str:
    cleaned = re.sub(r"[^\w\s+]", " ", name.lower())
    return " ".join(cleaned.split())


def _build_app_catalog() -> dict[str, tuple[str, str, str]]:
    catalog: dict[str, tuple[str, str, str]] = {}

    # 1. Start Menu & Desktop shortcuts
    roots = [
        Path(os.environ.get("APPDATA", "")) / "Microsoft/Windows/Start Menu/Programs",
        Path(os.environ.get("PROGRAMDATA", "")) / "Microsoft/Windows/Start Menu/Programs",
        Path.home() / "Desktop",
        Path(os.environ.get("PUBLIC", "C:/Users/Public")) / "Desktop",
    ]
    for root in roots:
        if not root.exists():
            continue
        for ext in ("*.lnk", "*.url", "*.exe"):
            for item in root.rglob(ext):
                norm = _normalize_name(item.stem)
                if norm:
                    catalog[norm] = (item.stem, "file", str(item))

    # 2. Windows Get-StartApps (Microsoft Store, UWP, Xbox, Squirrel, and all Start apps)
    try:
        proc = subprocess.run(
            ["powershell", "-NoProfile", "-Command", "Get-StartApps | ConvertTo-Json -Compress"],
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            creationflags=subprocess.CREATE_NO_WINDOW,
            timeout=6,
            check=False,
        )
        raw_json = proc.stdout.strip()
        if raw_json:
            items = json.loads(raw_json)
            if isinstance(items, dict):
                items = [items]
            for entry in items:
                disp = str(entry.get("Name") or "").strip()
                app_id = str(entry.get("AppID") or "").strip()
                norm = _normalize_name(disp)
                if norm and app_id:
                    catalog[norm] = (disp, "startapp", app_id)
    except Exception:
        pass

    # 3. Epic Games Launcher manifests (Fortnite, Bloons TD 6, Unreal Engine, etc.)
    epic_manifests = Path("C:/ProgramData/Epic/EpicGamesLauncher/Data/Manifests")
    if epic_manifests.exists():
        for item_file in epic_manifests.glob("*.item"):
            try:
                data = json.loads(item_file.read_text(encoding="utf-8", errors="replace"))
                disp = str(data.get("DisplayName") or "").strip()
                ns = data.get("CatalogNamespace")
                cid = data.get("CatalogItemId")
                app_name = data.get("AppName")
                norm = _normalize_name(disp)
                if norm and ns and cid and app_name:
                    uri = f"com.epicgames.launcher://apps/{ns}%3A{cid}%3A{app_name}?action=launch&silent=true"
                    catalog[norm] = (disp, "uri", uri)
            except Exception:
                continue

    # 4. Steam app manifests (if installed)
    for steam_dir in (
        Path("C:/Program Files (x86)/Steam/steamapps"),
        Path("D:/SteamLibrary/steamapps"),
        Path("D:/Steam/steamapps"),
    ):
        if not steam_dir.exists():
            continue
        for acf in steam_dir.glob("appmanifest_*.acf"):
            try:
                content = acf.read_text(encoding="utf-8", errors="replace")
                appid_m = re.search(r'"appid"\s+"(\d+)"', content)
                name_m = re.search(r'"name"\s+"([^"]+)"', content)
                if appid_m and name_m:
                    disp = name_m.group(1).strip()
                    norm = _normalize_name(disp)
                    if norm:
                        catalog[norm] = (disp, "uri", f"steam://rungameid/{appid_m.group(1)}")
            except Exception:
                continue

    return catalog


def _get_app_catalog(refresh: bool = False) -> dict[str, tuple[str, str, str]]:
    global _APP_CATALOG
    with _CATALOG_LOCK:
        if _APP_CATALOG is None or refresh:
            _APP_CATALOG = _build_app_catalog()
        return _APP_CATALOG


def _is_noise_entry(norm_name: str, query: str) -> bool:
    noise_terms = ("uninstall", "documentation", "manuals", "module docs", "release notes", "visit ")
    for term in noise_terms:
        if term in norm_name and term.strip() not in query:
            return True
    return False


def _score_match(query: str, norm_name: str) -> float:
    if norm_name == query:
        return 100.0

    q_words = set(query.split())
    n_words = set(norm_name.split())

    if norm_name.startswith(query + " ") or (len(query) >= 4 and norm_name.startswith(query)):
        return 92.0 - len(norm_name) * 0.08

    if q_words and q_words.issubset(n_words):
        return 86.0 - len(norm_name) * 0.05

    if len(query) >= 3 and query in norm_name:
        return 80.0 - len(norm_name) * 0.05

    ratio = difflib.SequenceMatcher(None, query, norm_name).ratio()
    if ratio >= 0.68:
        return ratio * 75.0
    return 0.0


def _find_app(query: str) -> tuple[str, str, str] | None:
    norm_q = _normalize_name(query)
    norm_q = APP_ALIASES.get(norm_q, norm_q)
    if not norm_q:
        return None

    for refresh in (False, True):
        catalog = _get_app_catalog(refresh=refresh)
        best_score = 0.0
        best_entry: tuple[str, str, str] | None = None
        for norm_name, entry in catalog.items():
            if _is_noise_entry(norm_name, norm_q):
                continue
            score = _score_match(norm_q, norm_name)
            if score > best_score:
                best_score = score
                best_entry = entry
        if best_entry is not None and best_score >= 51.0:
            return best_entry
    return None


def _launch_app_entry(kind: str, target: str) -> None:
    if kind == "uri":
        os.startfile(target)
        return

    if kind == "file" or Path(target).exists():
        path = Path(target)
        cwd = str(path.parent) if path.parent.exists() else None
        res = ctypes.windll.shell32.ShellExecuteW(None, "open", str(path), None, cwd, 1)
        if res <= 32:
            os.startfile(str(path))
        return

    if target.startswith(("http://", "https://")):
        webbrowser.open(target)
        return

    os.startfile(f"shell:AppsFolder\\{target}")


def open_target(target: str) -> str:
    raw = target.strip().strip('"').strip("'")
    if not raw:
        return "Nothing to open."

    lowered = raw.lower()
    wants_folder = lowered.endswith(" folder")
    for suffix in (" folder", " app", " application", " game"):
        if lowered.endswith(suffix):
            lowered = lowered[: -len(suffix)].strip()

    if lowered.startswith(("http://", "https://", "www.")):
        url = raw if not lowered.startswith("www.") else f"https://{raw}"
        webbrowser.open(url)
        return f"Opened {url}"

    if lowered in KNOWN_FOLDERS:
        folder = KNOWN_FOLDERS[lowered]
        os.startfile(str(folder))
        return f"Opened folder {folder.name}"

    if wants_folder and "games" in KNOWN_FOLDERS:
        candidate_dir = KNOWN_FOLDERS["games"] / lowered
        if candidate_dir.exists():
            os.startfile(str(candidate_dir))
            return f"Opened folder {candidate_dir.name}"

    expanded = Path(os.path.expandvars(os.path.expanduser(raw)))
    if expanded.exists():
        os.startfile(str(expanded))
        return f"Opened {expanded.name or expanded}"

    if lowered in SYSTEM_APPS:
        os.startfile(SYSTEM_APPS[lowered])
        return f"Opened {lowered}"

    app_entry = _find_app(lowered)
    if app_entry is not None:
        disp_name, kind, launch_val = app_entry
        _launch_app_entry(kind, launch_val)
        return f"Opened {disp_name}"

    try:
        os.startfile(raw)
        return f"Opened {raw}"
    except OSError:
        return f"Could not find '{raw}' on this PC."


def _set_clipboard_text(text: str) -> None:
    subprocess.run(
        ["powershell", "-NoProfile", "-Command", "Set-Clipboard -Value ([Console]::In.ReadToEnd())"],
        input=text,
        text=True,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        creationflags=subprocess.CREATE_NO_WINDOW,
        check=False,
    )


def type_text(text: str, press_enter: bool = False) -> str:
    if not text:
        return "No text provided."

    if text.isascii():
        pyautogui.write(text, interval=0.015)
    else:
        _set_clipboard_text(text)
        time.sleep(0.05)
        pyautogui.hotkey("ctrl", "v")

    if press_enter:
        time.sleep(0.05)
        pyautogui.press("enter")
    return f"Typed text ({len(text)} chars)"


def _sleep_interruptible(seconds: float, cancel_event: threading.Event | None = None) -> None:
    end_t = time.perf_counter() + max(0.0, seconds)
    while True:
        if cancel_event is not None and cancel_event.is_set():
            break
        rem = end_t - time.perf_counter()
        if rem <= 0:
            break
        time.sleep(min(0.04, rem))


_HELD_VKS: list[int] = []
_HELD_MOUSE: list[int] = []


def hold_start(keys: str = "", mouse: str = "") -> str:
    parts_done: list[str] = []
    cleaned = keys.strip().lower()
    if cleaned:
        sep_norm = cleaned if cleaned in _VK_MAP else cleaned.replace("-", "+")
        parts = [p.strip() for p in sep_norm.split("+") if p.strip()]
        for p in parts:
            vk = _VK_MAP.get(_KEY_ALIASES.get(p, p))
            if vk is not None and vk not in _HELD_VKS:
                _send_key_event(vk, key_up=False)
                _HELD_VKS.append(vk)
        parts_done.append(cleaned)

    m = mouse.strip().lower()
    if m in ("left", "right"):
        down_flag = MOUSEEVENTF_RIGHTDOWN if m == "right" else MOUSEEVENTF_LEFTDOWN
        up_flag = MOUSEEVENTF_RIGHTUP if m == "right" else MOUSEEVENTF_LEFTUP
        if up_flag not in _HELD_MOUSE:
            _send_mouse_event(down_flag)
            _HELD_MOUSE.append(up_flag)
        parts_done.append(f"{m}-click")

    return f"Holding {' + '.join(parts_done)}" if parts_done else "Nothing to hold"


def release_all_holds() -> str:
    had_any = bool(_HELD_VKS or _HELD_MOUSE)
    while _HELD_VKS:
        vk = _HELD_VKS.pop()
        _send_key_event(vk, key_up=True)
    while _HELD_MOUSE:
        up_flag = _HELD_MOUSE.pop()
        _send_mouse_event(up_flag)
    return "Released held inputs" if had_any else "No held inputs"


_XBUTTON_MAP: dict[str, int] = {
    "mouse4": 0x0001,
    "xbutton1": 0x0001,
    "mouseback": 0x0001,
    "mouse5": 0x0002,
    "xbutton2": 0x0002,
    "mouseforward": 0x0002,
}


def press_keys(
    keys: str,
    hold_seconds: float = 0.0,
    cancel_event: threading.Event | None = None,
) -> str:
    cleaned = keys.strip().lower()
    if not cleaned:
        return "No keys provided."

    if cleaned in _XBUTTON_MAP:
        xb = _XBUTTON_MAP[cleaned]
        duration = min(20.0, max(0.06, float(hold_seconds or 0.06)))
        _send_mouse_event(MOUSEEVENTF_XDOWN, mouse_data=xb)
        try:
            _sleep_interruptible(duration, cancel_event)
        finally:
            _send_mouse_event(MOUSEEVENTF_XUP, mouse_data=xb)
        return f"Pressed {cleaned}"

    sep_norm = cleaned if cleaned in _VK_MAP else cleaned.replace("-", "+")
    parts = [part.strip() for part in sep_norm.split("+") if part.strip()]
    mapped = [_KEY_ALIASES.get(p, p) for p in parts]

    vks: list[int] = []
    for name in mapped:
        vk = _VK_MAP.get(name)
        if vk is None:
            if len(mapped) == 1:
                pyautogui.press(name)
            else:
                pyautogui.hotkey(*mapped)
            return f"Pressed {cleaned}"
        vks.append(vk)

    duration = min(20.0, max(0.06, float(hold_seconds or 0.06)))
    pressed: list[int] = []
    try:
        for vk in vks:
            _send_key_event(vk, key_up=False)
            pressed.append(vk)
            if len(vks) > 1:
                time.sleep(0.01)
        _sleep_interruptible(duration, cancel_event)
    finally:
        for vk in reversed(pressed):
            _send_key_event(vk, key_up=True)
            if len(pressed) > 1:
                time.sleep(0.008)

    if hold_seconds >= 0.2:
        return f"Held {cleaned} ({duration:.1f}s)"
    return f"Pressed {cleaned}"


def _click_ui_element_by_name(label: str, double_click: bool, right_click: bool) -> bool:
    needle = label.strip().lower()
    if not needle:
        return False

    try:
        with auto.UIAutomationInitializerInThread():
            fg = auto.GetForegroundControl()
            roots = [fg] if fg else []
            roots.append(auto.GetRootControl())

            for root in roots:
                max_depth = 7 if root != auto.GetRootControl() else 3
                for control, _depth in auto.WalkControl(root, includeTop=False, maxDepth=max_depth):
                    name = (control.Name or "").strip()
                    if not name:
                        continue
                    name_low = name.lower()
                    if name_low == needle or needle in name_low:
                        rect = control.BoundingRectangle
                        if rect.width() > 2 and rect.height() > 2:
                            cx = (rect.left + rect.right) // 2
                            cy = (rect.top + rect.bottom) // 2
                            _perform_mouse_click(cx, cy, double_click, right_click)
                            return True
    except Exception:
        return False
    return False


_USER32 = ctypes.windll.user32
_KERNEL32 = ctypes.windll.kernel32

_USER32.WindowFromPoint.argtypes = [wintypes.POINT]
_USER32.WindowFromPoint.restype = wintypes.HWND
_USER32.GetAncestor.argtypes = [wintypes.HWND, wintypes.UINT]
_USER32.GetAncestor.restype = wintypes.HWND
_USER32.GetForegroundWindow.argtypes = []
_USER32.GetForegroundWindow.restype = wintypes.HWND
_USER32.SetForegroundWindow.argtypes = [wintypes.HWND]
_USER32.SetForegroundWindow.restype = wintypes.BOOL
_USER32.BringWindowToTop.argtypes = [wintypes.HWND]
_USER32.BringWindowToTop.restype = wintypes.BOOL
_USER32.IsWindow.argtypes = [wintypes.HWND]
_USER32.IsWindow.restype = wintypes.BOOL
_USER32.GetWindowThreadProcessId.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.DWORD)]
_USER32.GetWindowThreadProcessId.restype = wintypes.DWORD
_USER32.AttachThreadInput.argtypes = [wintypes.DWORD, wintypes.DWORD, wintypes.BOOL]
_USER32.AttachThreadInput.restype = wintypes.BOOL
_USER32.MapVirtualKeyW.argtypes = [wintypes.UINT, wintypes.UINT]
_USER32.MapVirtualKeyW.restype = wintypes.UINT

INPUT_MOUSE = 0
INPUT_KEYBOARD = 1

MOUSEEVENTF_MOVE = 0x0001
MOUSEEVENTF_LEFTDOWN = 0x0002
MOUSEEVENTF_LEFTUP = 0x0004
MOUSEEVENTF_RIGHTDOWN = 0x0008
MOUSEEVENTF_RIGHTUP = 0x0010
MOUSEEVENTF_XDOWN = 0x0080
MOUSEEVENTF_XUP = 0x0100
MOUSEEVENTF_VIRTUALDESK = 0x4000
MOUSEEVENTF_ABSOLUTE = 0x8000

KEYEVENTF_EXTENDEDKEY = 0x0001
KEYEVENTF_KEYUP = 0x0002
KEYEVENTF_SCANCODE = 0x0008

_VK_MAP: dict[str, int] = {
    **{chr(c): c - 32 for c in range(ord("a"), ord("z") + 1)},
    **{str(d): 0x30 + d for d in range(10)},
    **{f"f{i}": 0x6F + i for i in range(1, 25)},
    **{f"num{d}": 0x60 + d for d in range(10)},
    "backspace": 0x08,
    "tab": 0x09,
    "enter": 0x0D,
    "shift": 0x10,
    "ctrl": 0x11,
    "alt": 0x12,
    "pause": 0x13,
    "capslock": 0x14,
    "esc": 0x1B,
    "space": 0x20,
    "pageup": 0x21,
    "pagedown": 0x22,
    "end": 0x23,
    "home": 0x24,
    "left": 0x25,
    "up": 0x26,
    "right": 0x27,
    "down": 0x28,
    "printscreen": 0x2C,
    "insert": 0x2D,
    "delete": 0x2E,
    "win": 0x5B,
    "lwin": 0x5B,
    "rwin": 0x5C,
    "apps": 0x5D,
    "nummult": 0x6A,
    "numplus": 0x6B,
    "numminus": 0x6D,
    "numdot": 0x6E,
    "numdiv": 0x6F,
    "lshift": 0xA0,
    "rshift": 0xA1,
    "lctrl": 0xA2,
    "rctrl": 0xA3,
    "lalt": 0xA4,
    "ralt": 0xA5,
    "volumemute": 0xAD,
    "volumedown": 0xAE,
    "volumeup": 0xAF,
    "nexttrack": 0xB0,
    "prevtrack": 0xB1,
    "stopmedia": 0xB2,
    "playpause": 0xB3,
    ";": 0xBA,
    "=": 0xBB,
    ",": 0xBC,
    "-": 0xBD,
    ".": 0xBE,
    "/": 0xBF,
    "`": 0xC0,
    "[": 0xDB,
    "\\": 0xDC,
    "]": 0xDD,
    "'": 0xDE,
}

_KEY_ALIASES: dict[str, str] = {
    "control": "ctrl",
    "windows": "win",
    "command": "win",
    "escape": "esc",
    "return": "enter",
    "spacebar": "space",
    "bksp": "backspace",
    "del": "delete",
    "ins": "insert",
    "pgup": "pageup",
    "pgdn": "pagedown",
    "prtsc": "printscreen",
    "mute": "volumemute",
    "tilde": "`",
    "backquote": "`",
    "minus": "-",
    "equals": "=",
    "plus": "=",
    "semicolon": ";",
    "comma": ",",
    "period": ".",
    "slash": "/",
    "backslash": "\\",
    "lbracket": "[",
    "rbracket": "]",
    "quote": "'",
    "arrowup": "up",
    "arrowdown": "down",
    "arrowleft": "left",
    "arrowright": "right",
}

_EXTENDED_VKS = {
    0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28,
    0x2C, 0x2D, 0x2E, 0x5B, 0x5C, 0x5D, 0x6F, 0xA3, 0xA5,
}


class _MOUSEINPUT(ctypes.Structure):
    _fields_ = [
        ("dx", wintypes.LONG),
        ("dy", wintypes.LONG),
        ("mouseData", wintypes.DWORD),
        ("dwFlags", wintypes.DWORD),
        ("time", wintypes.DWORD),
        ("dwExtraInfo", ctypes.c_size_t),
    ]


class _KEYBDINPUT(ctypes.Structure):
    _fields_ = [
        ("wVk", wintypes.WORD),
        ("wScan", wintypes.WORD),
        ("dwFlags", wintypes.DWORD),
        ("time", wintypes.DWORD),
        ("dwExtraInfo", ctypes.c_size_t),
    ]


class _INPUTUNION(ctypes.Union):
    _fields_ = [("mi", _MOUSEINPUT), ("ki", _KEYBDINPUT)]


class _INPUT(ctypes.Structure):
    _fields_ = [("type", wintypes.DWORD), ("u", _INPUTUNION)]


def _send_mouse_event(flags: int, dx: int = 0, dy: int = 0, mouse_data: int = 0) -> None:
    inp = _INPUT(type=INPUT_MOUSE, u=_INPUTUNION(mi=_MOUSEINPUT(dx, dy, mouse_data, flags, 0, 0)))
    _USER32.SendInput(1, ctypes.byref(inp), ctypes.sizeof(_INPUT))


def _send_key_event(vk: int, key_up: bool = False) -> None:
    scan = _USER32.MapVirtualKeyW(vk, 0)
    flags = KEYEVENTF_KEYUP if key_up else 0
    if vk in _EXTENDED_VKS:
        flags |= KEYEVENTF_EXTENDEDKEY
    inp = _INPUT(
        type=INPUT_KEYBOARD,
        u=_INPUTUNION(ki=_KEYBDINPUT(vk, scan, flags, 0, 0)),
    )
    _USER32.SendInput(1, ctypes.byref(inp), ctypes.sizeof(_INPUT))


def _send_mouse_move_abs(x: int, y: int) -> None:
    vx = _USER32.GetSystemMetrics(76)
    vy = _USER32.GetSystemMetrics(77)
    vw = max(2, _USER32.GetSystemMetrics(78))
    vh = max(2, _USER32.GetSystemMetrics(79))
    ax = ((x - vx) * 65535) // (vw - 1)
    ay = ((y - vy) * 65535) // (vh - 1)
    _send_mouse_event(MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK, ax, ay)


def focus_hwnd(hwnd: int | None) -> bool:
    if not hwnd or not _USER32.IsWindow(hwnd):
        return False
    fg = _USER32.GetForegroundWindow()
    if fg == hwnd:
        return True

    fg_tid = _USER32.GetWindowThreadProcessId(fg, None) if fg else 0
    cur_tid = _KERNEL32.GetCurrentThreadId()
    attached = False
    if fg_tid and fg_tid != cur_tid:
        attached = bool(_USER32.AttachThreadInput(cur_tid, fg_tid, True))
    try:
        _USER32.BringWindowToTop(hwnd)
        _USER32.SetForegroundWindow(hwnd)
    finally:
        if attached:
            _USER32.AttachThreadInput(cur_tid, fg_tid, False)
    return _USER32.GetForegroundWindow() == hwnd


def _perform_mouse_click(
    x: int,
    y: int,
    double_click: bool,
    right_click: bool,
    hold_seconds: float = 0.065,
    cancel_event: threading.Event | None = None,
) -> None:
    pyautogui.moveTo(x, y, duration=0.05)
    _send_mouse_move_abs(x, y)

    hit_hwnd = _USER32.WindowFromPoint(wintypes.POINT(x, y))
    root_hwnd = _USER32.GetAncestor(hit_hwnd, 2) if hit_hwnd else None
    if root_hwnd and _USER32.GetForegroundWindow() != root_hwnd:
        focused = focus_hwnd(root_hwnd)
        time.sleep(0.14)
        if not focused and _USER32.GetForegroundWindow() != root_hwnd:
            _send_mouse_event(MOUSEEVENTF_LEFTDOWN)
            time.sleep(0.04)
            _send_mouse_event(MOUSEEVENTF_LEFTUP)
            time.sleep(0.14)

    _send_mouse_event(MOUSEEVENTF_MOVE, 1, 0)
    time.sleep(0.01)
    _send_mouse_event(MOUSEEVENTF_MOVE, -1, 0)
    _send_mouse_move_abs(x, y)
    time.sleep(0.045)

    _hold_mouse_button(
        right_click=right_click,
        double_click=double_click,
        hold_seconds=hold_seconds,
        cancel_event=cancel_event,
    )


def _hold_mouse_button(
    right_click: bool,
    double_click: bool,
    hold_seconds: float,
    cancel_event: threading.Event | None = None,
) -> None:
    down_flag = MOUSEEVENTF_RIGHTDOWN if right_click else MOUSEEVENTF_LEFTDOWN
    up_flag = MOUSEEVENTF_RIGHTUP if right_click else MOUSEEVENTF_LEFTUP
    clicks = 2 if (double_click and not right_click) else 1
    duration = min(20.0, max(0.06, float(hold_seconds or 0.065)))

    for i in range(clicks):
        _send_mouse_event(down_flag)
        try:
            _sleep_interruptible(duration if clicks == 1 else 0.06, cancel_event)
        finally:
            _send_mouse_event(up_flag)
        if i + 1 < clicks:
            time.sleep(0.06)


def click_target(
    label: str = "",
    x_1000: int = -1,
    y_1000: int = -1,
    double_click: bool = False,
    right_click: bool = False,
    hold_seconds: float = 0.065,
    cancel_event: threading.Event | None = None,
) -> str:
    if 0 <= x_1000 <= 1000 and 0 <= y_1000 <= 1000:
        screen_w, screen_h = pyautogui.size()
        px = max(1, min(screen_w - 2, int(round(x_1000 * screen_w / 1000.0))))
        py = max(1, min(screen_h - 2, int(round(y_1000 * screen_h / 1000.0))))
        _perform_mouse_click(
            px, py, double_click, right_click, hold_seconds=hold_seconds, cancel_event=cancel_event
        )
        target_desc = f"'{label}' at ({px}, {py})" if label else f"({px}, {py})"
        if hold_seconds >= 0.25:
            return f"Held click on {target_desc} ({hold_seconds:.1f}s)"
        return f"Clicked {target_desc}"

    if label and _click_ui_element_by_name(label, double_click, right_click):
        return f"Clicked '{label}'"

    if x_1000 < 0 and y_1000 < 0 and not label:
        _hold_mouse_button(
            right_click=right_click,
            double_click=double_click,
            hold_seconds=hold_seconds,
            cancel_event=cancel_event,
        )
        btn = "right-click" if right_click else "left-click"
        if hold_seconds >= 0.25:
            return f"Held {btn} ({hold_seconds:.1f}s)"
        return f"Clicked {btn}"

    return f"Could not find '{label or 'target'}' on screen."


def drag_mouse(
    x_1000: int,
    y_1000: int,
    to_x_1000: int,
    to_y_1000: int,
    right_click: bool = False,
) -> str:
    if not (0 <= x_1000 <= 1000 and 0 <= y_1000 <= 1000 and 0 <= to_x_1000 <= 1000 and 0 <= to_y_1000 <= 1000):
        return "Invalid drag coordinates."

    screen_w, screen_h = pyautogui.size()
    x0 = max(1, min(screen_w - 2, int(round(x_1000 * screen_w / 1000.0))))
    y0 = max(1, min(screen_h - 2, int(round(y_1000 * screen_h / 1000.0))))
    x1 = max(1, min(screen_w - 2, int(round(to_x_1000 * screen_w / 1000.0))))
    y1 = max(1, min(screen_h - 2, int(round(to_y_1000 * screen_h / 1000.0))))

    _send_mouse_move_abs(x0, y0)
    time.sleep(0.06)
    down_flag = MOUSEEVENTF_RIGHTDOWN if right_click else MOUSEEVENTF_LEFTDOWN
    up_flag = MOUSEEVENTF_RIGHTUP if right_click else MOUSEEVENTF_LEFTUP
    _send_mouse_event(down_flag)
    try:
        steps = 12
        for step in range(1, steps + 1):
            t = step / steps
            ix = int(round(x0 + (x1 - x0) * t))
            iy = int(round(y0 + (y1 - y0) * t))
            _send_mouse_move_abs(ix, iy)
            time.sleep(0.015)
        time.sleep(0.06)
    finally:
        _send_mouse_event(up_flag)
    return f"Dragged ({x0}, {y0}) -> ({x1}, {y1})"


def steer_camera(yaw_degrees: float = 0.0, pitch_degrees: float = 0.0) -> str:
    counts_per_deg = 6.7
    yaw = max(-360.0, min(360.0, float(yaw_degrees or 0.0)))
    pitch = max(-120.0, min(120.0, float(pitch_degrees or 0.0)))
    total_dx = int(round(yaw * counts_per_deg))
    total_dy = int(round(-pitch * counts_per_deg))  # Positive pitch looks UP (-dy)

    if total_dx == 0 and total_dy == 0:
        return "Camera unchanged"

    mag = max(abs(yaw), abs(pitch))
    steps = max(8, min(28, int(round(mag / 6.0))))
    sent_dx = 0
    sent_dy = 0
    for step in range(1, steps + 1):
        t = step / steps
        cur_dx = int(round(total_dx * t))
        cur_dy = int(round(total_dy * t))
        step_dx = cur_dx - sent_dx
        step_dy = cur_dy - sent_dy
        if step_dx != 0 or step_dy != 0:
            _send_mouse_event(MOUSEEVENTF_MOVE, step_dx, step_dy)
            sent_dx = cur_dx
            sent_dy = cur_dy
        time.sleep(0.014)
    return f"Steered camera (yaw {yaw:+.0f}°, pitch {pitch:+.0f}°)"


def scroll_page(direction: str = "down", amount: int = 5) -> str:
    clicks = abs(amount) * 120
    if direction.lower() == "up":
        pyautogui.scroll(clicks)
    else:
        pyautogui.scroll(-clicks)
    return f"Scrolled {direction}"


def run_actions(
    actions: list[dict],
    cancel_event: threading.Event | None = None,
) -> list[str]:
    results: list[str] = []
    for idx, action in enumerate(actions):
        if cancel_event is not None and cancel_event.is_set():
            release_all_holds()
            break
        kind = (action.get("type") or "").strip().lower()
        if kind == "open":
            results.append(open_target(str(action.get("target", ""))))
            next_kind = (
                (actions[idx + 1].get("type") or "").strip().lower()
                if idx + 1 < len(actions)
                else ""
            )
            if next_kind and next_kind != "wait":
                _sleep_interruptible(1.2, cancel_event)
        elif kind == "type":
            results.append(
                type_text(
                    str(action.get("text", "")),
                    bool(action.get("press_enter", False)),
                )
            )
        elif kind == "keys":
            results.append(
                press_keys(
                    str(action.get("keys", "")),
                    float(action.get("hold_seconds", 0.0) or 0.0),
                    cancel_event=cancel_event,
                )
            )
        elif kind == "hold_start":
            results.append(
                hold_start(
                    keys=str(action.get("keys", "")),
                    mouse=str(action.get("mouse", "")),
                )
            )
        elif kind == "hold_stop":
            results.append(release_all_holds())
        elif kind == "click":
            results.append(
                click_target(
                    label=str(action.get("label", "")),
                    x_1000=int(action.get("x_1000", -1)),
                    y_1000=int(action.get("y_1000", -1)),
                    double_click=bool(action.get("double_click", False)),
                    right_click=bool(action.get("right_click", False)),
                    hold_seconds=float(action.get("hold_seconds", 0.065) or 0.065),
                    cancel_event=cancel_event,
                )
            )
        elif kind == "drag":
            results.append(
                drag_mouse(
                    x_1000=int(action.get("x_1000", -1)),
                    y_1000=int(action.get("y_1000", -1)),
                    to_x_1000=int(action.get("to_x_1000", -1)),
                    to_y_1000=int(action.get("to_y_1000", -1)),
                    right_click=bool(action.get("right_click", False)),
                )
            )
        elif kind == "camera":
            results.append(
                steer_camera(
                    yaw_degrees=float(action.get("yaw_degrees", 0.0) or 0.0),
                    pitch_degrees=float(action.get("pitch_degrees", 0.0) or 0.0),
                )
            )
        elif kind == "scroll":
            results.append(
                scroll_page(
                    direction=str(action.get("direction", "down")),
                    amount=int(action.get("amount", 5)),
                )
            )
        elif kind == "wait":
            seconds = min(10.0, max(0.1, float(action.get("seconds", 1.0))))
            _sleep_interruptible(seconds, cancel_event)
            results.append(f"Waited {seconds:.1f}s")
        time.sleep(0.03)
    return results
