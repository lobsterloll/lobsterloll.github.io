import json
import os
import platform
import queue
import shutil
import subprocess
import tempfile
import threading
import winreg
from datetime import datetime
from pathlib import Path
from typing import Callable

import mss
import psutil
from PIL import Image

MODEL_NAME = "gemini-4-hydrogen-low"
MAX_SESSION_TURNS = 26

SCREEN_KEYWORDS = (
    "screen",
    "see",
    "look",
    "showing",
    "what is this",
    "what's this",
    "whats this",
    "what's on",
    "whats on",
    "what is open",
    "what's open",
    "read this",
    "on my monitor",
    "desktop",
    "window",
    "page",
    "browser",
    "youtube",
    "video",
    "app",
    "game",
    "text",
    "read",
    "check",
    "help",
    "fix",
    "click",
    "double click",
    "right click",
    "press",
    "hit",
    "select",
    "choose",
    "pick",
    "tap",
    "button",
    "icon",
    "menu",
    "tab",
    "link",
    "where is",
    "create",
    "start",
    "join",
    "play",
    "world",
    "go to",
    "navigate",
    "settings",
    "scroll",
    "close",
    "turn on",
    "turn off",
    "change",
    "switch",
    "move",
    "walk",
    "turn",
    "camera",
    "punch",
    "mine",
    "craft",
    "jump",
    "find",
    "hold",
    "drag",
)

RESPONSE_SCHEMA = {
    "type": "object",
    "properties": {
        "reply": {
            "type": "string",
            "description": "Short, natural spoken reply to say out loud (1-2 concise sentences, no markdown).",
        },
        "actions": {
            "type": "array",
            "description": "Desktop actions to perform in order. Empty array if just answering a question.",
            "items": {
                "type": "object",
                "properties": {
                    "type": {
                        "type": "string",
                        "enum": [
                            "open",
                            "type",
                            "keys",
                            "hold_start",
                            "hold_stop",
                            "click",
                            "drag",
                            "camera",
                            "scroll",
                            "wait",
                        ],
                    },
                    "target": {
                        "type": "string",
                        "description": "For 'open': app name, game name, folder name (e.g. 'Downloads', 'Steam', 'Chrome'), file path, or URL.",
                    },
                    "text": {
                        "type": "string",
                        "description": "For 'type': exact text to type into the active field.",
                    },
                    "press_enter": {
                        "type": "boolean",
                        "description": "For 'type': whether to press Enter after typing.",
                    },
                    "keys": {
                        "type": "string",
                        "description": "For 'keys': any key or combo using '+' (e.g. 'w', 'a', 's', 'd', 'space', 'w+space', 'ctrl+w', 'shift', 'e', 'q', '1'..'9', 'f1'..'f12', 'esc', 'tab', 'enter', 'up', 'down', 'left', 'right', 'ctrl+c', 'alt+tab', 'win+d', 'volumeup', 'playpause').",
                    },
                    "hold_seconds": {
                        "type": "number",
                        "description": "For 'keys' or 'click': seconds to hold down continuously in one smooth action (up to 20s; e.g. 5.0 to walk ~22 blocks with 'w' or 'ctrl+w+space', 3.8 to break a wood block; 0 for tap).",
                    },
                    "mouse": {
                        "type": "string",
                        "description": "For 'hold_start': optional 'left' or 'right' mouse button to keep held continuously.",
                    },
                    "label": {
                        "type": "string",
                        "description": "For 'click': visible text/name of the UI item to click or select (empty string for 3D crosshair click).",
                    },
                    "x_1000": {
                        "type": "integer",
                        "description": "For 'click' or 'drag': horizontal 0..1000 position on screenshot, or -1 to click/hold at the current 3D game crosshair without moving cursor.",
                    },
                    "y_1000": {
                        "type": "integer",
                        "description": "For 'click' or 'drag': vertical 0..1000 position on screenshot, or -1 to click/hold at the current 3D game crosshair without moving cursor.",
                    },
                    "to_x_1000": {
                        "type": "integer",
                        "description": "For 'drag': destination horizontal 0..1000 position on screenshot.",
                    },
                    "to_y_1000": {
                        "type": "integer",
                        "description": "For 'drag': destination vertical 0..1000 position on screenshot.",
                    },
                    "yaw_degrees": {
                        "type": "number",
                        "description": "For 'camera': horizontal 3D camera turn in degrees. Positive turns RIGHT (e.g. 45, 90), negative turns LEFT (e.g. -45, -90).",
                    },
                    "pitch_degrees": {
                        "type": "number",
                        "description": "For 'camera': vertical 3D camera tilt in degrees. Positive looks UP (e.g. 20), negative looks DOWN (e.g. -25).",
                    },
                    "double_click": {"type": "boolean"},
                    "right_click": {"type": "boolean"},
                    "direction": {
                        "type": "string",
                        "description": "For 'scroll': 'up' or 'down'.",
                    },
                    "amount": {
                        "type": "integer",
                        "description": "For 'scroll': scroll steps (default 5).",
                    },
                    "seconds": {
                        "type": "number",
                        "description": "For 'wait': pause in seconds between chained actions (e.g. wait 1.5s after opening an app before typing).",
                    },
                },
                "required": ["type"],
            },
        },
        "goal_plan": {
            "type": "string",
            "description": "Concise tracker of the FINAL goal and remaining steps (e.g. 'Goal: Stone Pickaxe | Done: wooden pickaxe | Remaining: mine 3 stone, craft stone pickaxe'). Empty string for simple 1-step commands.",
        },
        "done": {
            "type": "boolean",
            "description": "True ONLY when the user's FINAL goal itself is 100% complete (never true after only an intermediate prerequisite like wooden pickaxe when goal is stone pickaxe).",
        },
        "expect_reply": {
            "type": "boolean",
            "description": "True if your reply asks the user a question or naturally invites a spoken follow-up; False if the task/answer is completely finished and no reply is needed.",
        },
        "camera_on": {
            "type": "boolean",
            "description": "True ONLY if the user is asking to turn on, open, start, or use the camera/webcam or look at them/something. False for status questions like 'is my camera on?'.",
        },
        "camera_off": {
            "type": "boolean",
            "description": "True ONLY if the user is asking to turn off, stop using, or close the camera/webcam or stop looking. False for status questions like 'is my camera on?'.",
        },
        "keep_camera_on": {
            "type": "boolean",
            "description": "True ONLY if the user explicitly asks to keep or leave the camera on while dismissing the assistant or returning to the orb.",
        },
        "end_conversation": {
            "type": "boolean",
            "description": "True if the user is ending the conversation or dismissing you (e.g. 'turn back into a dot', 'im done with you for now', 'thats all thanks', 'you can go now', 'bye').",
        },
        "point_x_1000": {
            "type": "integer",
            "description": "When the user is pointing in the camera image, horizontal 0..1000 coordinate of the pointed-at target on the camera image; -1 otherwise.",
        },
        "point_y_1000": {
            "type": "integer",
            "description": "When the user is pointing in the camera image, vertical 0..1000 coordinate of the pointed-at target on the camera image; -1 otherwise.",
        },
        "settings_patch": {
            "type": "string",
            "description": "Optional JSON object string of live UI settings to update immediately (e.g. '{\"camera_shape\": \"triangle\", \"glow_enabled\": false}'). Allowed keys: camera_shape (circle|triangle|square|rectangle), camera_size, camera_offset_x, camera_offset_y, glow_enabled, glow_reach_ratio, glow_color_rgb, orb_size, orb_color_rgb, toast_x, toast_y, toast_font, toast_size, toast_color_rgb, anim_speed, post_speech_fade_ms. Empty string if not changing settings.",
        },
        "code_edits": {
            "type": "array",
            "description": "Optional exact search-and-replace edits to ui.py ONLY when a requested visual change cannot be done via settings_patch. Never edit core files. Empty array otherwise.",
            "items": {
                "type": "object",
                "properties": {
                    "file": {"type": "string", "enum": ["ui.py"]},
                    "target": {"type": "string"},
                    "replacement": {"type": "string"},
                },
                "required": ["file", "target", "replacement"],
            },
        },
        "reset_to_default": {
            "type": "boolean",
            "description": "True ONLY if the user asks to reset customizations, settings, or UI back to default.",
        },
        "highlight_add": {
            "type": "string",
            "description": "Optional JSON object string to highlight a pointed-at or named object in the camera preview: '{\"label\": \"apple\", \"box_1000\": [x0, y0, x1, y1], \"color_rgb\": [255, 65, 65]}'. Empty string if not adding a highlight.",
        },
        "highlight_clear": {
            "type": "string",
            "description": "Set to 'all' if the user asks to clear or remove camera highlights; empty string otherwise.",
        },
        "profile_action": {
            "type": "string",
            "description": "Optional JSON object string for customization profiles: '{\"action\":\"save\",\"name\":\"blue one\"}' (name empty if not given), '{\"action\":\"discard\"}', '{\"action\":\"switch\",\"name\":\"blue one\"}', or '{\"action\":\"list\"}'. Empty string if none.",
        },
    },
    "required": [
        "reply",
        "actions",
        "goal_plan",
        "done",
        "expect_reply",
        "camera_on",
        "camera_off",
        "keep_camera_on",
        "end_conversation",
        "point_x_1000",
        "point_y_1000",
        "settings_patch",
        "code_edits",
        "reset_to_default",
        "highlight_add",
        "highlight_clear",
        "profile_action",
    ],
}

SYSTEM_PROMPT = """You are a friendly, fast desktop voice assistant on Windows.
Keep 'reply' short, natural, and conversational for Text-to-Speech (plain text, NO markdown symbols like ** or `). Always lead with a short, direct first sentence (under 10 words) so voice playback starts immediately.
You do NOT execute shell commands yourself — instead, populate the 'actions' array so the desktop controller executes them:
- To launch apps, games, folders, or websites: use {"type": "open", "target": "<name or url>"}.
- To type text for the user: use {"type": "type", "text": "<text>", "press_enter": true/false}.
- To press or hold any keyboard keys/chords for a set duration: use {"type": "keys", "keys": "<key or combo>", "hold_seconds": <0..20>}. Supports all keys: movement ('w','a','s','d','space','w+space' to walk & jump up blocks, 't+w' to sprint, 'shift' to sneak), game keys ('e' inventory, 'q' drop, 'f1'..'f12', 'esc', 'tab', 'up','down','left','right'), mouse side buttons ('mouse4' back, 'mouse5' forward), and shortcuts ('ctrl+c', 'alt+tab', 'win+d', 'volumeup', 'playpause').
- MINECRAFT KEYBINDS (Junha's custom binds — always use these in Minecraft):
  * Sprint/run: 't' (hold 't+w' to sprint forward)
  * Hotbar slots: slot 1='1', slot 2='2', slot 3='3', slot 4='4', slot 5='f', slot 6='c', slot 7='mouse4' (mouse side button back), slot 8='mouse5' (mouse side button forward), slot 9='r'.
- For continuous non-stop movement/mining (when user says 'walk', 'keep walking', 'sprint', 'auto mine' without a close target): use {"type": "hold_start", "keys": "w"} (or "t+w", or "mouse": "left") with "done": true so it runs smoothly non-stop without pausing! Use {"type": "hold_stop"} to stop.
- To steer a 3D game camera (first/third person look): use {"type": "camera", "yaw_degrees": <+right / -left>, "pitch_degrees": <+up / -down>}.
- To click or hold mouse buttons:
  * On UI menus/inventories: {"type": "click", "label": "<name>", "x_1000": <0..1000>, "y_1000": <0..1000>, "double_click": false, "right_click": false}.
  * At the 3D in-game crosshair (punching/mining trees or blocks, attacking, placing/using blocks): set "label": "", "x_1000": -1, "y_1000": -1, and set "hold_seconds" (e.g. 3.8 with right_click=false to punch/break wood, ~2.5 with a wooden pickaxe on stone, or right_click=true to place/open a crafting table).
- To drag items or sliders: use {"type": "drag", "x_1000": <start>, "y_1000": <start>, "to_x_1000": <end>, "to_y_1000": <end>}.
- If a game pause menu (like 'Resume Game') is open when you need to play/move in 3D, click 'Resume Game' first.
- If no action is needed, return "actions": [] and "done": true.

GOAL MEMORY & MULTI-STAGE TASKS (CRITICAL):
- Always write and update "goal_plan" with the user's ULTIMATE FINAL GOAL, what is already done, and what sub-steps remain.
- NEVER set "done": true after completing only an intermediate prerequisite! For example, if the user asks to craft a STONE pickaxe, crafting a WOODEN pickaxe is NOT done — keep "done": false, equip/select the wooden pickaxe, mine 3 cobblestone/stone blocks, open the crafting table, and craft the STONE pickaxe before setting "done": true!
- Batch multiple actions into ONE 'actions' array whenever possible so execution is fast and NEVER stop after just 1 block:
  * When chopping a tree: in ONE turn, break the whole trunk without pausing between logs (e.g. hold left-click 3.5s, tilt camera pitch +26° and hold left-click 3.5s, tilt pitch +24° and hold left-click 3.5s, then tilt pitch -50° back level).
  * When mining multiple stone/ore blocks (e.g. 3 cobblestone for a stone pickaxe): in ONE turn, chain breaking 3 blocks in a row (hold left-click 2.2s, step forward 'w' 0.4s, hold left-click 2.2s, step forward 'w' 0.4s, hold left-click 2.2s) instead of stopping after 1 block!
  * On an open menu/inventory where multiple slots or recipe buttons are visible on the SAME screenshot, emit ALL clicks for that screen in ONE turn.
  * In 3D games when a target is visible, chain aiming ('camera'), walking the full distance ('keys' hold_seconds=3..7), and mining/interacting ('click') together in ONE turn.

CAMERA & CONVERSATION INTENTS:
- Set "camera_on": true ONLY when the user asks to turn on/open/use the camera, look at them/something, or asks a camera-view question while Camera status is OFF (e.g. "what am I doing?", "what am I looking at?", "what do you see?", "what am I pointing at?"). Set "camera_off": true ONLY when they ask to stop using/close/turn off the camera or stop looking. For status questions like "is my camera on?", answer using the camera status in the prompt and keep both false.
- POINTING & HIGHLIGHTING IN CAMERA: When a live webcam image is attached and the user asks "what is this", "what am I pointing at", "help me with this", or points with a finger/hand, trace the line from their pointing finger/hand to the specific object, paper item, or thing at the end of that line and answer ONLY about THAT pointed-at thing (not the whole scene). Set "point_x_1000" and "point_y_1000" (0..1000 on the webcam image) to that pointed-at target; if unsure, say what you think it is, set "expect_reply": true, and ask them to confirm. Otherwise set both to -1.
- HIGHLIGHT OBJECT: If the user asks to highlight an object in a colour (e.g. "highlight this in red", "highlight this blue", "make this glow green"), set "highlight_add" to a JSON string '{"label":"<name>","box_1000":[x0,y0,x1,y1],"color_rgb":[R,G,B]}' around that object in the webcam image. If they say "clear highlight" or "remove the highlight", set "highlight_clear": "all".
- Set "end_conversation": true (and "expect_reply": false) when the user wants to end the chat or dismiss you (e.g. "turn back into a dot", "I'm done with you for now", "that's all thanks", "you can go now", "bye").
- Set "keep_camera_on": true (with "end_conversation": true, "expect_reply": false) ONLY when they explicitly ask to keep/leave the camera on while dismissing you (e.g. "leave the camera on", "you can turn off and leave the camera there", "keep the camera there and go back to orb").

SELF-EDITING (MODIFYING YOUR OWN UI & CODE):
- You ONLY have access to edit "ui.py" (NEVER "siri_agy.py", "app.py", "brain.py", or "actions.py").
- When the user asks you to change your own appearance or UI behavior (e.g. "make the camera circle bigger", "make the camera rectangle and show the full field of view", "change the orb color", "move the text lower", "make the glow thicker"):
  1) Prefer "settings_patch" (JSON string) whenever possible — it applies instantly without restarting:
     * camera_shape ("circle" | "triangle" | "square" | "rectangle", default "circle"; "rectangle" shows full uncropped camera field of view)
     * camera_size (int 100..360, default 180), camera_offset_x (default 22), camera_offset_y (default 92)
     * glow_enabled (bool, default true), glow_reach_ratio (float 0.03..0.18, default 0.065), glow_color_rgb ([R,G,B])
     * orb_size (int 8..60, default 22), orb_color_rgb ([R,G,B])
     * toast_x (70), toast_y (110), toast_font ("Segoe UI"), toast_size (11), toast_color_rgb ([] for auto-contrast or [R,G,B])
     * anim_speed (float 0.4..2.5, default 1.0), post_speech_fade_ms (int 500..8000, default 2500)
  2) Use "code_edits" ONLY for "ui.py" when a visual change cannot be done via settings_patch (NEVER edit app.py, brain.py, or actions.py).
  3) Always follow Junha's taste rules: golden holy-light style, NO boxes or cards behind text, NO extra clutter text on screen, smooth animations.
  4) If the user asks to reset customizations or go back to default UI/settings, set "reset_to_default": true (otherwise false).
  5) CUSTOMIZATION PROFILES:
     - Save ("save this", "keep it", "save as blue one"): set "profile_action": '{"action":"save","name":"<name or empty>"}'. If no name was given, ask what to name it and set "expect_reply": true.
     - Discard ("discard", "throw it away", "undo", "never mind" about a customization): set "profile_action": '{"action":"discard"}'.
     - Switch ("switch to my blue one", "load the big camera one", "go back to default"): set "profile_action": '{"action":"switch","name":"<profile name or default>"}'.
     - List ("what profiles do I have", "list profiles"): set "profile_action": '{"action":"list"}'.
  6) Confirm concisely in 'reply' what you changed."""


def find_agy_executable() -> str:
    found = shutil.which("agy")
    if found:
        return found

    candidates = [
        Path.home() / ".gemini" / "bin" / "agy.exe",
        Path(os.environ.get("LOCALAPPDATA", "")) / "agy" / "bin" / "agy.exe",
    ]
    for candidate in candidates:
        if candidate.exists():
            return str(candidate)

    raise FileNotFoundError(
        "Could not find Antigravity CLI (agy.exe). Make sure Antigravity is installed."
    )


def needs_screenshot(user_text: str, screen_mode: str) -> bool:
    if screen_mode == "always":
        return True
    if screen_mode == "off":
        return False
    lowered = user_text.lower()
    return any(keyword in lowered for keyword in SCREEN_KEYWORDS)


def capture_screenshot(dest_path: Path, before_capture: Callable[[], None] | None = None, after_capture: Callable[[], None] | None = None) -> Path:
    if before_capture:
        before_capture()
    try:
        with mss.mss() as sct:
            monitor = sct.monitors[1]
            shot = sct.grab(monitor)
            img = Image.frombytes("RGB", shot.size, shot.bgra, "raw", "BGRX")
    finally:
        if after_capture:
            after_capture()

    max_width = 768
    if img.width > max_width:
        new_height = int(img.height * (max_width / img.width))
        img = img.resize((max_width, new_height), Image.Resampling.BILINEAR)

    img.save(dest_path, format="JPEG", quality=70)
    return dest_path


AGY_SESSION_SETTINGS = {
    "permissions": {
        "allow": ["read_url(*)"],
        "deny": [
            "command(*)",
            "unsandboxed(*)",
            "write_file(*)",
            "execute_url(*)",
            "mcp(*)",
        ],
    }
}


def _get_pc_summary() -> str:
    mfg, model, cpu = "", "", ""
    try:
        with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, r"HARDWARE\DESCRIPTION\System\BIOS") as key:
            mfg = str(winreg.QueryValueEx(key, "SystemManufacturer")[0]).strip()
            model = str(winreg.QueryValueEx(key, "SystemProductName")[0]).strip()
    except OSError:
        pass
    try:
        with winreg.OpenKey(
            winreg.HKEY_LOCAL_MACHINE, r"HARDWARE\DESCRIPTION\System\CentralProcessor\0"
        ) as key:
            cpu = str(winreg.QueryValueEx(key, "ProcessorNameString")[0]).strip()
    except OSError:
        cpu = platform.processor()

    ram_gb = round(psutil.virtual_memory().total / (1024 ** 3))
    free_gb = round(psutil.disk_usage("C:\\").free / (1024 ** 3))
    device_name = model if mfg.lower() in model.lower() else f"{mfg} {model}".strip()
    return f"Device: {device_name or 'Windows PC'}, CPU: {cpu}, RAM: {ram_gb} GB, Free C: {free_gb} GB"


class AntigravityBrain:
    def __init__(self) -> None:
        self.agy_path = find_agy_executable()
        self.runtime_dir = Path(tempfile.gettempdir()) / "siri_agy_helper"
        self.runtime_dir.mkdir(parents=True, exist_ok=True)
        self.schema_path = self.runtime_dir / "response_schema.json"
        self.settings_path = self.runtime_dir / "agy_settings.json"
        self.schema_path.write_text(json.dumps(RESPONSE_SCHEMA), encoding="utf-8")
        self.settings_path.write_text(json.dumps(AGY_SESSION_SETTINGS), encoding="utf-8")
        self.pc_summary = _get_pc_summary()

        self._session_lock = threading.Lock()
        self._proc: subprocess.Popen | None = None
        self._out_queue: queue.Queue[str | None] | None = None
        self._turn_count = 0
        self._shot_counter = 0
        self._last_screen_file: Path | None = None
        self._last_cam_file: Path | None = None

        self.unfinished_goal: str = ""
        self.unfinished_plan: str = ""

        # Pre-warm persistent streaming agy process in background so first voice command is fast
        threading.Thread(target=self._warmup, daemon=True).start()

    def _warmup(self) -> None:
        with self._session_lock:
            self._ensure_session_locked()

    def close(self) -> None:
        with self._session_lock:
            self._stop_proc_locked()

    def clear_goal(self) -> None:
        self.unfinished_goal = ""
        self.unfinished_plan = ""

    def _stop_proc_locked(self) -> None:
        proc = self._proc
        self._proc = None
        self._turn_count = 0
        if proc is None:
            return
        try:
            if proc.stdin:
                proc.stdin.close()
        except Exception:
            pass
        try:
            proc.terminate()
        except Exception:
            pass

    def _ensure_session_locked(self) -> bool:
        if self._proc is not None and self._proc.poll() is None:
            return True

        self._stop_proc_locked()
        cmd = [
            self.agy_path,
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--model",
            MODEL_NAME,
            "--settings",
            str(self.settings_path),
            "--json-schema",
            str(self.schema_path),
            "--add-dir",
            str(self.runtime_dir),
        ]
        self._proc = subprocess.Popen(
            cmd,
            cwd=str(self.runtime_dir),
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            text=True,
            encoding="utf-8",
            errors="replace",
            bufsize=1,
            creationflags=subprocess.CREATE_NO_WINDOW,
        )
        out_q: queue.Queue[str | None] = queue.Queue()
        self._out_queue = out_q
        proc_ref = self._proc

        def _reader() -> None:
            try:
                assert proc_ref.stdout is not None
                for raw_line in proc_ref.stdout:
                    out_q.put(raw_line)
            except Exception:
                pass
            finally:
                out_q.put(None)

        threading.Thread(target=_reader, daemon=True).start()

        init_prompt = (
            f"{SYSTEM_PROMPT}\n"
            f"Local PC info: {self.pc_summary}\n"
            "Session initialized. Reply 'Ready' with empty actions, empty goal_plan, and done=true."
        )
        res = self._send_turn_locked(init_prompt)
        return res is not None

    def _send_turn_locked(self, prompt_text: str, timeout_s: float = 45.0) -> dict | None:
        proc = self._proc
        out_q = self._out_queue
        if proc is None or proc.stdin is None or out_q is None:
            return None

        safe_prompt = prompt_text.lstrip("/") if prompt_text.startswith("/") else prompt_text
        msg = json.dumps({"event": "user", "message": {"content": safe_prompt}})
        try:
            proc.stdin.write(msg + "\n")
            proc.stdin.flush()
        except OSError:
            return None

        deadline = os.times().elapsed + timeout_s if hasattr(os.times(), "elapsed") else None
        import time as _time
        end_t = _time.monotonic() + timeout_s
        while True:
            rem = end_t - _time.monotonic()
            if rem <= 0:
                return None
            try:
                line = out_q.get(timeout=min(1.0, rem))
            except queue.Empty:
                if proc.poll() is not None:
                    return None
                continue
            if line is None:
                return None
            line = line.strip()
            if not line.startswith("{"):
                continue
            try:
                ev = json.loads(line)
            except json.JSONDecodeError:
                continue

            if ev.get("event") == "result":
                self._turn_count += 1
                result_obj = ev.get("result") or {}
                if result_obj.get("status") == "ERROR":
                    err = result_obj.get("error") or "Antigravity returned an error."
                    return {"reply": f"Sorry, I hit an error: {err}", "actions": [], "goal_plan": "", "done": True}
                structured = result_obj.get("structured_output")
                if isinstance(structured, dict):
                    return structured
                raw_resp = (result_obj.get("response") or "").strip()
                if raw_resp:
                    try:
                        return json.loads(raw_resp)
                    except json.JSONDecodeError:
                        return {"reply": raw_resp, "actions": [], "goal_plan": "", "done": True}
                return {"reply": "Done.", "actions": [], "goal_plan": "", "done": True}

    def _recycle_session(self) -> None:
        with self._session_lock:
            self._stop_proc_locked()
            self._ensure_session_locked()

    def _next_screen_path(self) -> Path:
        if self._last_screen_file is not None and self._last_screen_file.exists():
            try:
                self._last_screen_file.unlink()
            except OSError:
                pass
        self._shot_counter += 1
        path = self.runtime_dir / f"screen_{self._shot_counter}.jpg"
        self._last_screen_file = path
        return path

    def _next_cam_path(self) -> Path:
        if self._last_cam_file is not None and self._last_cam_file.exists():
            try:
                self._last_cam_file.unlink()
            except OSError:
                pass
        self._shot_counter += 1
        path = self.runtime_dir / f"cam_{self._shot_counter}.jpg"
        self._last_cam_file = path
        return path

    def ask(
        self,
        user_text: str,
        screen_mode: str = "auto",
        before_capture: Callable[[], None] | None = None,
        after_capture: Callable[[], None] | None = None,
        last_step_summary: str = "",
        active_plan: str = "",
        prev_goal: str = "",
        prev_plan: str = "",
        force_screen: bool = False,
        camera_frame_saver: Callable[[Path], bool] | None = None,
    ) -> dict:
        combined_check_text = f"{prev_goal} {user_text}".strip()
        attach_screen = force_screen or needs_screenshot(combined_check_text, screen_mode)
        screen_note = ""
        if attach_screen:
            shot_path = capture_screenshot(self._next_screen_path(), before_capture, after_capture)
            screen_note = f"\nCurrent live screen: @{shot_path.name}"

        cam_note = "\nCamera status: OFF"
        if camera_frame_saver is not None:
            cam_path = self._next_cam_path()
            if camera_frame_saver(cam_path):
                cam_note = (
                    f"\nCamera status: ON (live webcam image: @{cam_path.name})"
                    f"\nRead @{cam_path.name} carefully if the user is showing a paper/homework/object, pointing at something (trace their pointing finger/hand to the target at the end of that line and focus on THAT item), or asking what they are doing, holding, wearing, looking at, or what you see around them — describe naturally and briefly."
                )
            else:
                cam_note = "\nCamera status: ON"

        settings_note = ""
        user_dir_str = os.environ.get("GLASS_USER_DIR", "")
        if not user_dir_str:
            try:
                import winreg
                with winreg.OpenKey(winreg.HKEY_CURRENT_USER, r"Software\GlassAssistant") as k:
                    user_dir_str, _ = winreg.QueryValueEx(k, "DataDir")
            except OSError:
                user_dir_str = ""
        if user_dir_str:
            udir = Path(user_dir_str)
            settings_file = udir / "settings.json"
            if settings_file.exists():
                try:
                    settings_note = f"\nCurrent UI settings: {settings_file.read_text(encoding='utf-8').strip()}"
                except OSError:
                    pass
            prof_dir = udir / "profiles"
            if prof_dir.exists():
                names = [p.stem.replace("_", " ") for p in sorted(prof_dir.glob("*.json"))]
                if names:
                    settings_note += f"\nSaved customization profiles: {', '.join(names)}"
        ui_note = ""
        ui_words = ("ui", "orb", "glow", "shape", "circle", "triangle", "square", "rectangle", "fov", "field of view", "font", "toast", "text", "color", "colour", "thicker", "thinner", "bigger", "smaller")
        if any(w in user_text.lower() for w in ui_words):
            src_ui = None
            if user_dir_str:
                cand = Path(user_dir_str) / "code" / "ui.py"
                if cand.exists():
                    src_ui = cand
            if src_ui is None:
                cand_def = Path(__file__).resolve().parent / "ui.py"
                if cand_def.exists():
                    src_ui = cand_def
            if src_ui is not None:
                try:
                    dst_ui = self.runtime_dir / "ui.py"
                    dst_ui.write_text(src_ui.read_text(encoding="utf-8"), encoding="utf-8")
                    ui_note = "\nEditable UI source file: @ui.py (only edit ui.py via code_edits, never siri_agy.py)"
                except OSError:
                    pass
        media_note = f"{screen_note}{cam_note}{settings_note}{ui_note}"

        now_str = datetime.now().strftime("%I:%M %p")
        effective_goal = user_text
        if last_step_summary:
            prompt = (
                f"ACTIVE FINAL GOAL (DO NOT STOP AT INTERMEDIATE ITEMS): {user_text}\n"
                f"Previous goal plan: {active_plan or 'In progress'}\n"
                f"Last executed step: {last_step_summary}"
                f"{media_note}\n"
                f"Inspect the live screen, update goal_plan, and emit the next batched actions. "
                f"Set done=true ONLY if '{user_text}' itself is completely finished."
            )
        elif prev_goal:
            effective_goal = f"{prev_goal} (Updated: {user_text})"
            prompt = (
                f"[{now_str}] USER INTERRUPTED MID-TASK WITH AN UPDATE:\n"
                f"Previous active command: {prev_goal}\n"
                f"Progress before interruption: {prev_plan or 'In progress'}\n"
                f"New user message: {user_text}"
                f"{media_note}\n"
                "INSTRUCTIONS:\n"
                "- If the user wants to stop/cancel, return empty actions, empty goal_plan, done=true, and confirm you stopped.\n"
                "- If the user is adding to, modifying, or continuing the previous command, DO NOT FORGET the previous command — merge both into goal_plan and continue executing from the current screen.\n"
                "- Only drop the previous command if the user clearly asked for a completely unrelated task."
            )
        else:
            resume_hint = ""
            if self.unfinished_goal:
                resume_hint = (
                    f"Note — previous paused/unfinished goal was '{self.unfinished_goal}' "
                    f"({self.unfinished_plan}). Merge or resume it if the user is adding to it or asking to continue.\n"
                )
            prompt = (
                f"[{now_str}] {resume_hint}"
                f"User request / FINAL GOAL: {user_text}"
                f"{media_note}"
            )

        with self._session_lock:
            payload = None
            if self._ensure_session_locked():
                payload = self._send_turn_locked(prompt)
            if payload is None:
                self._stop_proc_locked()
                if self._ensure_session_locked():
                    payload = self._send_turn_locked(prompt)

        if payload is None:
            payload = {"reply": "Sorry, Antigravity session failed to respond.", "actions": [], "goal_plan": "", "done": True}

        reply = str(payload.get("reply") or "Done.").strip()
        actions = payload.get("actions")
        if not isinstance(actions, list):
            actions = []
        goal_plan = str(payload.get("goal_plan") or "").strip()
        done = bool(payload.get("done", True))
        expect_reply = bool(payload.get("expect_reply", False))

        if done:
            self.unfinished_goal = ""
            self.unfinished_plan = ""
            if self._turn_count >= MAX_SESSION_TURNS:
                threading.Thread(target=self._recycle_session, daemon=True).start()
        else:
            self.unfinished_goal = effective_goal
            self.unfinished_plan = goal_plan

        try:
            px_1000 = int(payload.get("point_x_1000", -1))
            py_1000 = int(payload.get("point_y_1000", -1))
        except (TypeError, ValueError):
            px_1000, py_1000 = -1, -1

        raw_patch = str(payload.get("settings_patch") or "").strip()
        settings_patch: dict = {}
        if raw_patch.startswith("{"):
            try:
                parsed_patch = json.loads(raw_patch)
                if isinstance(parsed_patch, dict):
                    settings_patch = parsed_patch
            except json.JSONDecodeError:
                pass
        code_edits = payload.get("code_edits")
        if not isinstance(code_edits, list):
            code_edits = []

        raw_hl = str(payload.get("highlight_add") or "").strip()
        highlight_add: dict | None = None
        if raw_hl.startswith("{"):
            try:
                parsed_hl = json.loads(raw_hl)
                if isinstance(parsed_hl, dict) and isinstance(parsed_hl.get("box_1000"), list):
                    highlight_add = parsed_hl
            except json.JSONDecodeError:
                pass

        raw_pa = str(payload.get("profile_action") or "").strip()
        profile_action: dict | None = None
        if raw_pa.startswith("{"):
            try:
                parsed_pa = json.loads(raw_pa)
                if isinstance(parsed_pa, dict) and parsed_pa.get("action"):
                    profile_action = parsed_pa
            except json.JSONDecodeError:
                pass

        return {
            "reply": reply,
            "actions": actions,
            "goal_plan": goal_plan,
            "effective_goal": effective_goal,
            "done": done,
            "expect_reply": expect_reply,
            "camera_on": bool(payload.get("camera_on", False)),
            "camera_off": bool(payload.get("camera_off", False)),
            "keep_camera_on": bool(payload.get("keep_camera_on", False)),
            "end_conversation": bool(payload.get("end_conversation", False)),
            "point_x_1000": px_1000,
            "point_y_1000": py_1000,
            "settings_patch": settings_patch,
            "code_edits": code_edits,
            "reset_to_default": bool(payload.get("reset_to_default", False)),
            "highlight_add": highlight_add,
            "highlight_clear": str(payload.get("highlight_clear") or "").strip().lower(),
            "profile_action": profile_action,
            "used_screen": attach_screen,
        }
