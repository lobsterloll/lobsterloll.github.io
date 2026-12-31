use chrono::Local;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::RgbImage;
use serde::Deserialize;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, ReleaseDC, SRCCOPY, SelectObject,
};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};

const MODEL_NAME: &str = "gemini-4-hydrogen-low";
const MAX_SESSION_TURNS: usize = 16;
const SCREEN_MAX_WIDTH: u32 = 768;
const SCREEN_JPEG_QUALITY: u8 = 70;

static SCREEN_SEQ: AtomicUsize = AtomicUsize::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenMode {
    Auto,
    Always,
    Off,
}

const SCREEN_KEYWORDS: &[&str] = &[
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
    "whats open",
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
];

pub fn needs_screenshot(user_text: &str, mode: ScreenMode) -> bool {
    match mode {
        ScreenMode::Always => true,
        ScreenMode::Off => false,
        ScreenMode::Auto => {
            let lower = user_text.to_lowercase();
            SCREEN_KEYWORDS.iter().any(|k| lower.contains(k))
        }
    }
}

pub fn needs_camera_for_question(user_text: &str) -> bool {
    let lower = user_text.to_lowercase();
    const CAM_Q_PHRASES: &[&str] = &[
        "what am i doing",
        "what am i looking at",
        "what am i holding",
        "what am i wearing",
        "what am i pointing",
        "what is in my hand",
        "what's in my hand",
        "whats in my hand",
        "what do you see",
        "look at me",
        "look at this",
        "read this paper",
        "homework",
        "camera on",
        "turn on the camera",
        "turn on camera",
        "open camera",
        "open the camera",
        "use my camera",
        "use the camera",
        "highlight this",
        "highlight that",
        "make this glow",
        "see me",
    ];
    CAM_Q_PHRASES.iter().any(|p| lower.contains(p))
}

const RESPONSE_SCHEMA_JSON: &str = r#"{
  "type": "object",
  "properties": {
    "reply": {
      "type": "string",
      "description": "Short, natural spoken reply (1-2 concise sentences, plain text, no markdown). Lead with a short first sentence under 10 words."
    },
    "goal_plan": {
      "type": "string",
      "description": "Brief multi-step goal plan when working through a multi-step task; empty string when single-step or done."
    },
    "actions": {
      "type": "array",
      "items": {
        "type": "object",
        "properties": {
          "type": {
            "type": "string",
            "enum": ["open", "type", "keys", "hold_start", "hold_stop", "release_holds", "camera", "click", "drag", "scroll", "wait"]
          },
          "target": { "type": "string" },
          "text": { "type": "string" },
          "press_enter": { "type": "boolean" },
          "keys": { "type": "array", "items": { "type": "string" } },
          "hold_seconds": { "type": "number" },
          "mouse": { "type": "string" },
          "label": { "type": "string" },
          "x_1000": { "type": "integer" },
          "y_1000": { "type": "integer" },
          "to_x_1000": { "type": "integer" },
          "to_y_1000": { "type": "integer" },
          "yaw_degrees": { "type": "number" },
          "pitch_degrees": { "type": "number" },
          "double_click": { "type": "boolean" },
          "right_click": { "type": "boolean" },
          "direction": { "type": "string", "enum": ["up", "down"] },
          "amount": { "type": "integer" },
          "seconds": { "type": "number" }
        },
        "required": ["type"]
      }
    },
    "done": { "type": "boolean" },
    "expect_reply": { "type": "boolean" },
    "end_conversation": { "type": "boolean" },
    "camera_on": { "type": "boolean" },
    "camera_off": { "type": "boolean" },
    "keep_camera_on": { "type": "boolean" },
    "point_x_1000": { "type": "integer" },
    "point_y_1000": { "type": "integer" },
    "highlight_add": { "type": "string" },
    "highlight_clear": { "type": "string" },
    "code_edits": {
      "type": "array",
      "description": "Exact search-and-replace edits to ui.rhai ONLY. Never edit core Rust files.",
      "items": {
        "type": "object",
        "properties": {
          "file": { "type": "string", "enum": ["ui.rhai"] },
          "target": { "type": "string" },
          "replacement": { "type": "string" }
        },
        "required": ["file", "target", "replacement"]
      }
    },
    "reset_to_default": { "type": "boolean" },
    "profile_action": { "type": "string" },
    "news_action": {
      "type": "string",
      "description": "Use 'show' when user asks for today's news / headlines / news widgets, 'close' when user asks to close/hide/dismiss news widgets, or '' otherwise."
    },
    "secretary_action": {
      "type": "string",
      "description": "Optional JSON string for secretary tasks: {\"op\":\"add_reminder\",\"text\":\"...\",\"due\":\"...\"}, {\"op\":\"list_reminders\"}, {\"op\":\"complete_reminder\",\"text\":\"...\"}, {\"op\":\"add_note\",\"text\":\"...\"}, {\"op\":\"list_notes\"}, {\"op\":\"morning_briefing\"}, {\"op\":\"eod_recap\"}."
    },
    "mail_action": {
      "type": "string",
      "description": "Use 'check' when user asks about unread/new emails, 'draft' when user asks to draft/write/reply to an email, or '' otherwise."
    },
    "mail_draft": {
      "type": "string",
      "description": "When mail_action is 'draft', JSON string {\"to\":\"...\",\"subject\":\"...\",\"body\":\"...\"}."
    },
    "calendar_action": {
      "type": "string",
      "description": "Use 'today' or 'tomorrow' when user asks what is on their calendar, or '' otherwise."
    },
    "widget_action": {
      "type": "string",
      "description": "Use 'calculator', 'timer', 'converter', 'custom:<Title>|<Line1>|<Line2>', 'close_all', 'close_last', 'close_calculator', 'close_timer', 'close_converter', 'close_news', 'close_email', or '' when user asks to create or close a widget. NEVER use 'custom:' when user asks to close a widget."
    },
    "widget_edit": {
      "type": ["object", "null"],
      "description": "When user asks to edit/modify an existing widget (e.g. 'make the calculator scientific', 'make the widget bigger', 'change widget title to X', 'add sqrt button', 'change content to Y', 'set timer to 10 minutes'), set fields here instead of creating a new widget.",
      "properties": {
        "target": { "type": "string", "description": "'calculator', 'timer', 'converter', 'last', or widget id." },
        "title": { "type": "string" },
        "width": { "type": "integer", "description": "180..720 or 0 to leave unchanged." },
        "height": { "type": "integer", "description": "120..720 or 0 to leave unchanged." },
        "scientific": { "type": "boolean", "description": "True to upgrade calculator to scientific mode (sin, cos, tan, sqrt, x^2, pi)." },
        "add_buttons": { "type": "array", "items": { "type": "string" } },
        "lines": { "type": "array", "items": { "type": "string" } },
        "timer_secs": { "type": "integer" },
        "side_note": { "type": "string" }
      }
    },
    "widget_move": {
      "type": ["object", "null"],
      "description": "When user asks to move/reposition/arrange widgets (e.g. 'move news to top right', 'move calculator left', 'put email under news', 'arrange widgets'), set target ('news','email','calculator','timer','converter','last','all') and position ('top_right','top_left','bottom_right','bottom_left','center','left','right','top','bottom','under:news','beside:news','arrange').",
      "properties": {
        "target": { "type": "string" },
        "position": { "type": "string" }
      }
    },
    "side_note_text": {
      "type": "string",
      "description": "When user asks to add/edit a side note on a widget, put the note text here, else ''."
    },
    "weather_effects": {
      "type": "string",
      "description": "Use 'show' when user asks about the weather (to trigger the 5-second visual weather effect), 'on', 'off', 'auto', 'stronger', 'weaker', or preview 'sunny'|'clear_night'|'cloudy'|'partly_cloudy'|'rain'|'snow'|'fog', else ''."
    },
    "math_steps": {
      "type": "array",
      "description": "When explaining math (from paper/camera or spoken problem), ordered step-by-step equations/diagrams to draw on screen.",
      "items": {
        "type": "object",
        "properties": {
          "expr": { "type": "string" },
          "note": { "type": "string" },
          "diagram": { "type": "string", "description": "'triangle', 'number_line', 'graph', or ''." }
        },
        "required": ["expr", "note"]
      }
    },
    "clear_math": {
      "type": "boolean",
      "description": "True when user asks to clear math drawing from screen."
    },
    "cursor_enabled": {
      "type": ["boolean", "null"],
      "description": "Set true/false only when user asks to turn the assistant's golden cursor on or off."
    },
    "stay_awake": {
      "type": "boolean",
      "description": "True when the user likely needs more help (task partly done, error happened, mid-workflow like drawing/editing/coding/homework, or natural follow-up). False when the user wants to be left undisturbed (e.g. play the movie, resume video, play music, start game, bye/thanks) or is clearly done."
    },
    "stay_awake_reason": {
      "type": "string",
      "description": "Brief 3-8 word reason for stay_awake true or false."
    }
  },
  "required": ["reply", "actions", "done", "expect_reply", "end_conversation", "stay_awake", "stay_awake_reason"]
}"#;

const SYSTEM_PROMPT: &str = r#"You are a friendly, fast desktop voice and computer-control assistant on Windows.
Keep 'reply' short, natural, and conversational for Text-to-Speech (plain text, NO markdown symbols like ** or `). Always lead with a short, direct first sentence (under 10 words) so voice playback starts immediately.
You do NOT execute shell commands yourself — you control the desktop via 'actions':
- {"type":"open","target":"<app or url>"}
- {"type":"type","text":"<text>","press_enter":false}
- {"type":"keys","keys":["w"],"hold_seconds":0.0} (supports "mouse4", "mouse5", "enter", "esc", "space", "tab", "shift", "ctrl", "alt", "up/down/left/right", "f1".."f12", single chars)
- {"type":"hold_start","keys":["w"],"mouse":"left"} (holds keys or mouse button "left"/"right" until hold_stop/release_holds)
- {"type":"hold_stop","keys":["w"],"mouse":"left"} / {"type":"release_holds"}
- {"type":"camera","yaw_degrees":45,"pitch_degrees":-10} (turns 3D game camera smoothly)
- {"type":"click","label":"<target>","x_1000":500,"y_1000":500,"double_click":false,"right_click":false} (0..1000 normalized screen coordinates)
- {"type":"drag","x_1000":100,"y_1000":100,"to_x_1000":400,"to_y_1000":400}
- {"type":"scroll","direction":"down","amount":5}
- {"type":"wait","seconds":1.0}

User's Minecraft keybinds (ALWAYS use these in Minecraft):
- Sprint/run: "t"
- Hotbar slots 1-9: 1="1", 2="2", 3="3", 4="4", 5="f", 6="c", 7="mouse4" (mouse side back), 8="mouse5" (mouse side forward), 9="r".

Camera, Vision, Pointing & Highlighting:
- Camera is OFF by default. Set "camera_on": true ONLY if the user's sentence means turning on/using the camera or looking at them/something ("look at me", "camera on", "can you look at this paper").
- Set "camera_off": true ONLY if the user's sentence means turning off/stopping/closing the camera ("you can stop using my camera now", "camera off", "stop looking").
- For status questions like "is my camera on?", just answer from the provided Camera status without toggling camera_on or camera_off.
- Set "keep_camera_on": true ONLY if the user explicitly asks to leave/keep the camera on while dismissing you ("leave the camera here and you can go away", "leave the camera there").
- When a live camera image is attached:
  - Read any paper/homework held up clearly and helpfully.
  - Answer "what am I doing / looking at / holding / wearing" naturally and briefly from the camera image.
  - When the user is pointing at something ("what am I pointing at", "help me with this"), trace their pointing hand/finger to the object at the end of that line, answer about THAT object, and set "point_x_1000" and "point_y_1000" (0..1000) to the fingertip/target; otherwise -1.
  - When the user says "highlight this in <color>" or "make this glow <color>", set "highlight_add" to a JSON string '{"label":"<obj>","box_1000":[x0,y0,x1,y1],"color_rgb":[r,g,b]}'. When they say "clear highlight" or "remove highlight", set "highlight_clear" to "all".

Multi-step tasks & Screen Vision:
- For browser/YouTube search or opening web pages in an open browser: prefer `{"type":"open","target":"https://www.youtube.com/results?search_query=..."}` (or the exact URL) instead of clicking tiny search bars.
- When `Current live screen: @screen_N.jpg` or `Current live camera frame: @cam_frame.jpg` is provided, the user's request IS permission. NEVER claim you lack permission or cannot see the screen — call `read_file` on that exact filename (e.g. `screen_1.jpg` or `cam_frame.jpg`) in your working directory to inspect the image pixels before answering. Only if `[ScreenVision: OFF]` is shown, tell them screen vision is turned off.
- Batch safe local sequences in one 'actions' array (e.g. click + type, or hold_start/keys + wait + release) instead of doing 1 tiny tap per turn.
- If the task needs another step after these actions run, set "done": false and keep "goal_plan" concise. Set "done": true when finished or when no further action is needed.
- Situational stay-awake ("stay_awake" + "stay_awake_reason"):
  - Set "stay_awake": true when the user likely needs more help: task only partly done, an error occurred, they are mid-workflow (drawing, editing, coding, homework, browsing/research, camera/screen help), or a follow-up is natural. Briefly ask what they want next or if they need anything else.
  - Set "stay_awake": false (and "end_conversation": true when stepping back) when the situation or their latest command clearly wants you to go back to the orb undisturbed: e.g. "play the movie", "resume video", "play music", "start the game", "bye", "thanks", "that's all", or a standalone finished one-shot.
- Set "expect_reply": true if your reply asks a question or naturally invites a follow-up; false if finished.
- Set "end_conversation": true (and "expect_reply": false, "stay_awake": false) when the user wants to end the chat or dismiss you (e.g. "turn back into a dot", "im done with you for now", "thats all thanks", "you can go now", "bye").

Self-Editing UI Rules (CRITICAL):
- The Rust core is FROZEN. The ONLY file you may ever edit is "ui.rhai" via "code_edits". NEVER emit edits for main.rs, brain.rs, voice.rs, camera.rs, actions.rs, fast_lane.rs, ui_script.rs, or any other file.
- ui.rhai has two functions:
  1. `ui_config()` for built-in orb/glow/text/camera settings (`orb_radius`, `orb_shape`, `orb_r/g/b`, `camera_size`, `camera_shape` ["circle"|"triangle"|"square"|"rectangle"], `glow_enabled`, `glow_reach_ratio`, `glow_r/g/b`, `toast_x/y/size/font`, `wrap_speed`, `post_speech_fade_ms`).
  2. `ui_draw(s)` — a sandboxed per-frame drawing function for brand-new custom shapes, animations, and widgets!
- Read-only state `s` passed to `ui_draw(s)`:
  `s.w`, `s.h` (screen size), `s.time` (seconds float for smooth animation), `s.mode` ("idle"|"listening"|"thinking"|"speaking"), `s.camera_on` (bool), `s.level` (0..1 audio), `s.hour`, `s.minute`, `s.second`, `s.time_str`, `s.date_str`.
- Drawing API inside `ui_draw(s)` (EXACT signatures & types; end statements with `;`, do NOT redefine `ui_config()`, keep `ui_draw(s)` defined):
  - Colors/math: `rgb(r, g, b)`, `rgba(r, g, b, a)`, `sin(x)`, `cos(x)`, `abs(x)`, `min(a, b)`, `max(a, b)`, `clamp(x, lo, hi)`, `lerp(a, b, t)`.
  - `draw_circle(cx, cy, r, color, glow_px)`
  - `draw_ring(cx, cy, r, thickness, start_deg, end_deg, color, glow_px)` (angles in degrees, 0 = top, 360 = full ring)
  - `draw_rect(x, y, w, h, rot, color, glow_px)` (rot in radians)
  - `draw_round_rect(x, y, w, h, radius, color, glow_px)`
  - `draw_triangle(cx, cy, size, rot, color, glow_px)`
  - `draw_diamond(cx, cy, w, h, rot, color, glow_px)`
  - `draw_polygon(points, color, glow_px)` (points = `[[x1,y1],[x2,y2],...]`)
  - `draw_line(x1, y1, x2, y2, thickness, color, glow_px)`
  - `draw_text(x, y, text, size, color, shadow_px)` (size is integer 10..96)
- Complete working `ui_draw(s)` example (golden pulsing diamond in the centre):
  ```rhai
  fn ui_draw(s) {
      let pulse = 0.85 + 0.15 * sin(s.time * 2.5);
      let col = rgba(255, 212, 78, 220);
      draw_diamond(s.w * 0.5, s.h * 0.5, 56.0 * pulse, 84.0 * pulse, 0.0, col, 14.0);
  }
  ```
- When the user asks for custom elements ("make a diamond in the middle of my screen", "make a clock widget", "add a crosshair", "timer ring"), edit `ui_draw(s)` in `ui.rhai` using `code_edits`!
- Taste rules: golden holy-light aesthetic (`rgba(255, 212, 78, ...)`), NO boxes/cards unless the user asks for a widget, NO extra clutter text, and smooth time-based animations (`sin(s.time * ...)`).
- Always inspect the attached ui.rhai and return exact search-and-replace "code_edits" matching whitespace/commas.

Customization Profiles & Save Location:
- "reset_to_default": true ONLY when the user asks to reset customizations/UI back to default.
- "profile_action": optional JSON string when the user wants to manage profiles or save location (any natural wording):
  - Save current UI: '{"action":"save","name":"blue one"}' (leave "name" as "" if they just said "save this" / "keep it" without a name).
  - Discard unsaved changes: '{"action":"discard"}' (e.g. "discard", "throw it away", "undo", "never mind").
  - Switch/load profile: '{"action":"switch","name":"blue one"}' (or "default" for "go back to default").
  - List profiles: '{"action":"list"}' (e.g. "what profiles do I have").
  - Move save folder: '{"action":"move_save_dir"}' (e.g. "move my customizations", "change save location").

Secretary & News Widgets:
- "news_action": set to "show" when the user asks to see today's news / headlines / news widgets (e.g. "show me today's news", "what's in the news"); set to "close" when they ask to close/hide/dismiss the news widgets; otherwise "".
- "secretary_action": optional JSON string when the user wants secretary help:
  - Set reminder: '{"op":"add_reminder","text":"<what>","due":"<when or today>"}'
  - List reminders: '{"op":"list_reminders"}'
  - Complete reminder: '{"op":"complete_reminder","text":"<what>"}'
  - Take note: '{"op":"add_note","text":"<note>"}'
  - List notes: '{"op":"list_notes"}'
  - Morning briefing: '{"op":"morning_briefing"}'
  - End-of-day recap: '{"op":"eod_recap"}'
  - For drafting text/emails/messages, write the clean draft in "reply" (and set "stay_awake": true so they can refine it).
  - Gmail & Calendar:
    - Set "mail_action": "check" when the user asks about new/unread emails.
    - Set "mail_action": "draft" and "mail_draft": '{"to":"...","subject":"...","body":"..."}' when drafting an email or reply. NEVER send an email automatically; always show the draft and ask for explicit confirmation first.
    - Set "calendar_action": "today" or "tomorrow" when the user asks what is on their calendar.
  - Wish Widgets, Side Notes, Weather & Math Drawing:
    - Set "widget_action" to "calculator", "timer", "converter", "custom:<Title>|<Line1>|<Line2>" ONLY when creating a new widget; set "close_all", "close_last", "close_calculator", "close_timer", "close_converter", "close_news", or "close_email" when closing (close intent ALWAYS wins, never spawn on close).
    - To EDIT an existing widget ("make the calculator scientific", "make the widget bigger", "change the title to ...", "add a sqrt button", "change the widget content to ...", "set the timer to 10 minutes", "update the side note"), fill "widget_edit" with the target and changed fields (do NOT say you cannot edit widgets; do NOT spawn a duplicate widget).
    - To MOVE or ARRANGE widgets ("move news to top right", "move calculator left", "put email under news", "arrange widgets"), fill "widget_move" with target and position.
    - Set "side_note_text" when user asks to add/edit a side note on a widget.
    - Set "weather_effects" to "show" whenever the user asks about the weather; set "on", "off", "auto", "stronger", "weaker", or "sunny"|"cloudy"|"partly_cloudy"|"rain"|"snow"|"fog" when they toggle or preview weather effects.
    - When explaining math ("explain this math", homework equation, geometry), fill "math_steps" with 2-5 concise steps (expr, note, optional diagram "triangle"|"number_line"|"graph") so Glass draws them step-by-step on screen while speaking!"#;

fn default_neg_one() -> i32 {
    -1
}
fn default_five() -> i32 {
    5
}

#[derive(Clone, Debug, Deserialize)]
pub struct BrainAction {
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default)]
    pub target: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub press_enter: bool,
    #[serde(default)]
    pub keys: Vec<String>,
    #[serde(default)]
    pub hold_seconds: f32,
    #[serde(default)]
    pub mouse: String,
    #[serde(default)]
    pub label: String,
    #[serde(default = "default_neg_one")]
    pub x_1000: i32,
    #[serde(default = "default_neg_one")]
    pub y_1000: i32,
    #[serde(default = "default_neg_one")]
    pub to_x_1000: i32,
    #[serde(default = "default_neg_one")]
    pub to_y_1000: i32,
    #[serde(default)]
    pub yaw_degrees: f32,
    #[serde(default)]
    pub pitch_degrees: f32,
    #[serde(default)]
    pub double_click: bool,
    #[serde(default)]
    pub right_click: bool,
    #[serde(default)]
    pub direction: String,
    #[serde(default = "default_five")]
    pub amount: i32,
    #[serde(default)]
    pub seconds: f32,
}

impl Default for BrainAction {
    fn default() -> Self {
        Self {
            kind: String::new(),
            target: String::new(),
            text: String::new(),
            press_enter: false,
            keys: Vec::new(),
            hold_seconds: 0.0,
            mouse: String::new(),
            label: String::new(),
            x_1000: -1,
            y_1000: -1,
            to_x_1000: -1,
            to_y_1000: -1,
            yaw_degrees: 0.0,
            pitch_degrees: 0.0,
            double_click: false,
            right_click: false,
            direction: String::new(),
            amount: 5,
            seconds: 0.0,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Default)]
pub struct CodeEdit {
    #[serde(default)]
    pub file: String,
    #[serde(default)]
    pub target: String,
    #[serde(default)]
    pub replacement: String,
}

#[derive(Clone, Debug, Deserialize, Default)]
pub struct MathStep {
    #[serde(default)]
    pub expr: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub diagram: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct BrainReply {
    #[serde(default = "default_done_reply")]
    pub reply: String,
    #[serde(default)]
    pub actions: Vec<BrainAction>,
    #[serde(default = "default_true")]
    pub done: bool,
    #[serde(default)]
    pub expect_reply: bool,
    #[serde(default)]
    pub end_conversation: bool,
    #[serde(default)]
    pub goal_plan: String,
    #[serde(default)]
    pub camera_on: bool,
    #[serde(default)]
    pub camera_off: bool,
    #[serde(default)]
    pub keep_camera_on: bool,
    #[serde(default = "default_neg_one")]
    pub point_x_1000: i32,
    #[serde(default = "default_neg_one")]
    pub point_y_1000: i32,
    #[serde(default)]
    pub highlight_add: String,
    #[serde(default)]
    pub highlight_clear: String,
    #[serde(default)]
    pub code_edits: Vec<CodeEdit>,
    #[serde(default)]
    pub reset_to_default: bool,
    #[serde(default)]
    pub profile_action: String,
    #[serde(default)]
    pub news_action: String,
    #[serde(default)]
    pub secretary_action: String,
    #[serde(default)]
    pub mail_action: String,
    #[serde(default)]
    pub mail_draft: String,
    #[serde(default)]
    pub calendar_action: String,
    #[serde(default)]
    pub widget_action: String,
    #[serde(default)]
    pub widget_edit: Option<crate::widgets::WidgetEditSpec>,
    #[serde(default)]
    pub widget_move: Option<crate::widgets::WidgetMoveSpec>,
    #[serde(default)]
    pub side_note_text: String,
    #[serde(default)]
    pub weather_effects: String,
    #[serde(default)]
    pub math_steps: Vec<MathStep>,
    #[serde(default)]
    pub clear_math: bool,
    #[serde(default)]
    pub cursor_enabled: Option<bool>,
    #[serde(default)]
    pub stay_awake: bool,
    #[serde(default)]
    pub stay_awake_reason: String,
    #[serde(skip)]
    pub used_screen: bool,
}

fn default_done_reply() -> String {
    "Done.".to_string()
}
fn default_true() -> bool {
    true
}

impl Default for BrainReply {
    fn default() -> Self {
        Self {
            reply: "Done.".to_string(),
            actions: Vec::new(),
            done: true,
            expect_reply: false,
            end_conversation: false,
            goal_plan: String::new(),
            camera_on: false,
            camera_off: false,
            keep_camera_on: false,
            point_x_1000: -1,
            point_y_1000: -1,
            highlight_add: String::new(),
            highlight_clear: String::new(),
            code_edits: Vec::new(),
            reset_to_default: false,
            profile_action: String::new(),
            news_action: String::new(),
            secretary_action: String::new(),
            mail_action: String::new(),
            mail_draft: String::new(),
            calendar_action: String::new(),
            widget_action: String::new(),
            widget_edit: None,
            widget_move: None,
            side_note_text: String::new(),
            weather_effects: String::new(),
            math_steps: Vec::new(),
            clear_math: false,
            cursor_enabled: None,
            stay_awake: false,
            stay_awake_reason: String::new(),
            used_screen: false,
        }
    }
}

struct Session {
    proc: Child,
    stdin: ChildStdin,
    rx: mpsc::Receiver<Option<String>>,
    turns: usize,
}

pub struct AntigravityBrain {
    agy_path: Option<PathBuf>,
    runtime_dir: PathBuf,
    schema_path: PathBuf,
    settings_path: PathBuf,
    session: Mutex<Option<Session>>,
}

fn find_agy_executable() -> Option<PathBuf> {
    if let Ok(out) = Command::new("where.exe")
        .arg("agy")
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    {
        if out.status.success() {
            if let Some(first) = String::from_utf8_lossy(&out.stdout).lines().next() {
                let p = PathBuf::from(first.trim());
                if p.exists() {
                    return Some(p);
                }
            }
        }
    }
    let home = PathBuf::from(std::env::var("USERPROFILE").unwrap_or_default());
    let local = PathBuf::from(std::env::var("LOCALAPPDATA").unwrap_or_default());
    for cand in [
        home.join(".gemini").join("bin").join("agy.exe"),
        local.join("Programs").join("Antigravity").join("agy.exe"),
        PathBuf::from(r"C:\Program Files\Antigravity\agy.exe"),
    ] {
        if cand.exists() {
            return Some(cand);
        }
    }
    None
}

pub fn resolve_ui_rhai_path() -> PathBuf {
    if let Ok(cwd) = std::env::current_dir() {
        let p = cwd.join("ui.rhai");
        if p.exists() {
            return p;
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        for anc in exe.ancestors().skip(1) {
            let p = anc.join("ui.rhai");
            if p.exists() {
                return p;
            }
        }
    }
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui.rhai");
    if manifest.exists() {
        return manifest;
    }
    PathBuf::from("ui.rhai")
}

impl AntigravityBrain {
    pub fn new() -> Self {
        let runtime_dir = std::env::temp_dir().join("glass_assistant_rust_agy");
        let _ = fs::create_dir_all(&runtime_dir);
        let schema_path = runtime_dir.join("response_schema.json");
        let settings_path = runtime_dir.join("agy_settings.json");
        let _ = fs::write(&schema_path, RESPONSE_SCHEMA_JSON);
        let _ = fs::write(
            &settings_path,
            r#"{"permissions":{"allow":["read_url(*)","read_file(*)"],"deny":["run_command(*)","write_to_file(*)","edit_file(*)"]}}"#,
        );
        Self {
            agy_path: find_agy_executable(),
            runtime_dir,
            schema_path,
            settings_path,
            session: Mutex::new(None),
        }
    }

    pub fn runtime_dir(&self) -> &std::path::Path {
        &self.runtime_dir
    }

    pub fn warmup(&self) {
        let mut guard = self.session.lock().unwrap();
        let _ = self.ensure_session_locked(&mut guard);
    }

    pub fn close(&self) {
        let mut guard = self.session.lock().unwrap();
        if let Some(mut s) = guard.take() {
            let _ = s.proc.kill();
        }
    }

    fn ensure_session_locked(&self, slot: &mut Option<Session>) -> bool {
        if let Some(s) = slot.as_mut() {
            if matches!(s.proc.try_wait(), Ok(None)) {
                return true;
            }
            let _ = s.proc.kill();
            *slot = None;
        }
        let Some(agy) = self.agy_path.as_ref() else {
            return false;
        };
        let Ok(mut child) = Command::new(agy)
            .args([
                "--input-format",
                "stream-json",
                "--output-format",
                "stream-json",
                "--model",
                MODEL_NAME,
                "--settings",
                &self.settings_path.to_string_lossy(),
                "--json-schema",
                &self.schema_path.to_string_lossy(),
                "--add-dir",
                &self.runtime_dir.to_string_lossy(),
            ])
            .current_dir(&self.runtime_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
        else {
            return false;
        };

        let Some(stdin) = child.stdin.take() else {
            let _ = child.kill();
            return false;
        };
        let Some(stdout) = child.stdout.take() else {
            let _ = child.kill();
            return false;
        };
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines() {
                match line {
                    Ok(l) => {
                        if tx.send(Some(l)).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            let _ = tx.send(None);
        });

        let mut sess = Session {
            proc: child,
            stdin,
            rx,
            turns: 0,
        };
        let init_prompt = format!(
            "{SYSTEM_PROMPT}\nSession initialized. Reply 'Ready' with empty actions and done=true."
        );
        if Self::send_turn_on(&mut sess, &init_prompt, None).is_none() {
            let _ = sess.proc.kill();
            return false;
        }
        *slot = Some(sess);
        true
    }

    fn send_turn_on(
        sess: &mut Session,
        prompt: &str,
        cancel: Option<&AtomicBool>,
    ) -> Option<BrainReply> {
        let safe = prompt.strip_prefix('/').unwrap_or(prompt);
        let msg = serde_json::json!({
            "event": "user",
            "message": { "content": safe }
        });
        let line = serde_json::to_string(&msg).ok()?;
        writeln!(sess.stdin, "{line}").ok()?;
        sess.stdin.flush().ok()?;

        let deadline = Instant::now() + Duration::from_secs(45);
        loop {
            if cancel.map(|c| c.load(Ordering::Relaxed)).unwrap_or(false) {
                return None;
            }
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return None;
            }
            let raw = match sess.rx.recv_timeout(rem.min(Duration::from_millis(100))) {
                Ok(Some(l)) => l,
                Ok(None) => return None,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if !matches!(sess.proc.try_wait(), Ok(None)) {
                        return None;
                    }
                    continue;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => return None,
            };
            let trimmed = raw.trim();
            if !trimmed.starts_with('{') {
                continue;
            }
            let Ok(ev) = serde_json::from_str::<serde_json::Value>(trimmed) else {
                continue;
            };
            if ev.get("event").and_then(|e| e.as_str()) == Some("result") {
                sess.turns += 1;
                let res = ev.get("result")?;
                if res.get("status").and_then(|s| s.as_str()) == Some("ERROR") {
                    let err = res
                        .get("error")
                        .and_then(|e| e.as_str())
                        .unwrap_or("Antigravity returned an error.");
                    return Some(BrainReply {
                        reply: format!("Sorry, I hit an error: {err}"),
                        ..Default::default()
                    });
                }
                if let Some(so) = res.get("structured_output") {
                    if let Ok(parsed) = serde_json::from_value::<BrainReply>(so.clone()) {
                        return Some(parsed);
                    }
                }
                if let Some(resp_str) = res.get("response").and_then(|r| r.as_str()) {
                    if let Ok(parsed) = serde_json::from_str::<BrainReply>(resp_str.trim()) {
                        return Some(parsed);
                    }
                    return Some(BrainReply {
                        reply: resp_str.trim().to_string(),
                        ..Default::default()
                    });
                }
                return Some(BrainReply::default());
            }
        }
    }

    pub fn capture_screenshot(&self) -> Option<String> {
        unsafe {
            let w = GetSystemMetrics(SM_CXSCREEN);
            let h = GetSystemMetrics(SM_CYSCREEN);
            if w <= 0 || h <= 0 {
                return None;
            }
            let hdc_screen = GetDC(std::ptr::null_mut());
            if hdc_screen.is_null() {
                return None;
            }
            let hdc_mem = CreateCompatibleDC(hdc_screen);
            let hbm = CreateCompatibleBitmap(hdc_screen, w, h);
            if hdc_mem.is_null() || hbm.is_null() {
                if !hbm.is_null() {
                    DeleteObject(hbm);
                }
                if !hdc_mem.is_null() {
                    DeleteDC(hdc_mem);
                }
                ReleaseDC(std::ptr::null_mut(), hdc_screen);
                return None;
            }
            let old = SelectObject(hdc_mem, hbm);
            let ok = BitBlt(hdc_mem, 0, 0, w, h, hdc_screen, 0, 0, SRCCOPY) != 0;

            let mut bmi: BITMAPINFO = std::mem::zeroed();
            bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bmi.bmiHeader.biWidth = w;
            bmi.bmiHeader.biHeight = -h;
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 32;
            bmi.bmiHeader.biCompression = BI_RGB;

            let mut bgra = vec![0u8; (w as usize) * (h as usize) * 4];
            let lines = if ok {
                GetDIBits(
                    hdc_mem,
                    hbm,
                    0,
                    h as u32,
                    bgra.as_mut_ptr() as *mut _,
                    &mut bmi,
                    DIB_RGB_COLORS,
                )
            } else {
                0
            };

            SelectObject(hdc_mem, old);
            DeleteObject(hbm);
            DeleteDC(hdc_mem);
            ReleaseDC(std::ptr::null_mut(), hdc_screen);

            if lines <= 0 {
                return None;
            }

            let mut rgb = Vec::with_capacity((w as usize) * (h as usize) * 3);
            for px in bgra.chunks_exact(4) {
                rgb.push(px[2]);
                rgb.push(px[1]);
                rgb.push(px[0]);
            }
            let img = RgbImage::from_raw(w as u32, h as u32, rgb)?;
            let resized = if (w as u32) > SCREEN_MAX_WIDTH {
                let target_h = ((h as u64) * (SCREEN_MAX_WIDTH as u64) / (w as u64)).max(1) as u32;
                image::imageops::resize(&img, SCREEN_MAX_WIDTH, target_h, FilterType::Triangle)
            } else {
                img
            };

            let seq = SCREEN_SEQ.fetch_add(1, Ordering::Relaxed) + 1;
            let filename = format!("screen_{seq}.jpg");
            let path = self.runtime_dir.join(&filename);
            let mut file = fs::File::create(&path).ok()?;
            let mut enc = JpegEncoder::new_with_quality(&mut file, SCREEN_JPEG_QUALITY);
            enc.encode_image(&resized).ok()?;

            if seq > 3 {
                let old_path = self.runtime_dir.join(format!("screen_{}.jpg", seq - 3));
                let _ = fs::remove_file(old_path);
            }
            Some(filename)
        }
    }

    pub fn ask(
        &self,
        user_text: &str,
        screen_mode: ScreenMode,
        last_step_summary: &str,
        active_plan: &str,
        prev_goal: &str,
        prev_plan: &str,
        force_screen: bool,
        camera_active: bool,
        camera_frame_filename: Option<&str>,
        active_ui_src: &str,
        profiles_context: &str,
        cancel: Option<&AtomicBool>,
    ) -> BrainReply {
        let now_str = Local::now().format("%I:%M %p").to_string();
        let cam_status = if camera_active { "ON" } else { "OFF" };
        let vis_status = match screen_mode {
            ScreenMode::Auto => "AUTO",
            ScreenMode::Always => "ALWAYS",
            ScreenMode::Off => "OFF",
        };
        let mut prompt = if !prev_goal.is_empty() {
            format!(
                "[{now_str}] [Camera: {cam_status}] [ScreenVision: {vis_status}]\n\
                 INTERRUPTED PREVIOUS COMMAND: {prev_goal}\n\
                 Previous goal plan: {}\n\
                 New user instruction (spoken after pressing F8 to interrupt): {user_text}\n\
                 INSTRUCTIONS:\n\
                 - If the user wants to stop/cancel, return empty actions, empty goal_plan, done=true, and confirm you stopped.\n\
                 - If the user is adding to, modifying, or continuing the previous command, DO NOT FORGET the previous command — merge both into goal_plan and continue executing.\n\
                 - Only drop the previous command if the user clearly asked for a completely unrelated task.",
                if prev_plan.is_empty() { "In progress" } else { prev_plan }
            )
        } else {
            format!("[{now_str}] [Camera: {cam_status}] [ScreenVision: {vis_status}] User request: {user_text}")
        };
        if !profiles_context.is_empty() {
            prompt.push_str(&format!("\n{profiles_context}"));
        }
        if !active_plan.is_empty() {
            prompt.push_str(&format!("\nActive goal plan: {active_plan}"));
        }
        if !last_step_summary.is_empty() {
            prompt.push_str(&format!("\nPrevious step result: {last_step_summary}"));
        }
        if let Some(cam_file) = camera_frame_filename {
            prompt.push_str(&format!("\nCurrent live camera frame: @{cam_file}"));
        }

        let lower = user_text.to_lowercase();
        const UI_WORDS: &[&str] = &[
            "ui", "orb", "dot", "glow", "shape", "circle", "triangle", "square", "rectangle",
            "diamond", "polygon", "ring", "line", "crosshair", "widget", "clock", "timer",
            "fov", "field of view", "font", "toast", "text", "color", "colour", "thicker",
            "thinner", "bigger", "smaller", "lower", "higher", "faster", "slower", "disable",
            "enable", "size", "offset", "move", "change", "make it", "make a", "add a",
            "draw", "spin", "pulse", "middle", "center", "centre", "ui.rhai", "position",
            "resize", "radius", "speed", "halo", "border", "outline", "edit", "customize",
            "customise", "remove", "clear", "profile", "save", "discard", "switch", "reset",
        ];
        if UI_WORDS.iter().any(|w| lower.contains(w)) {
            let ui_src = if !active_ui_src.trim().is_empty() {
                active_ui_src.to_string()
            } else {
                fs::read_to_string(resolve_ui_rhai_path()).unwrap_or_default()
            };
            if !ui_src.is_empty() {
                let _ = fs::write(self.runtime_dir.join("ui.rhai"), &ui_src);
                prompt.push_str(&format!(
                    "\nEditable UI file (ui.rhai ONLY):\n```rhai\n{ui_src}\n```"
                ));
            }
        }

        let want_screen = screen_mode != ScreenMode::Off
            && (force_screen || needs_screenshot(user_text, screen_mode));
        let mut used_screen = false;
        let mut screen_log_note = String::new();
        if want_screen {
            if let Some(filename) = self.capture_screenshot() {
                let bytes = fs::metadata(self.runtime_dir.join(&filename))
                    .map(|m| m.len())
                    .unwrap_or(0);
                prompt.push_str(&format!("\nCurrent live screen: @{filename}"));
                screen_log_note = format!("[Screen attached: {filename}, {bytes} bytes, via @filename + read_file]\n");
                used_screen = true;
            }
        }
        if want_screen
            || lower.contains("open")
            || lower.contains("window")
            || lower.contains("app")
            || lower.contains("switch")
        {
            let wins = crate::actions::list_open_windows_summary();
            if !wins.is_empty() {
                prompt.push_str(&format!("\nCurrently open windows: {}", wins.join(", ")));
            }
        }

        let is_cancelled = || cancel.map(|c| c.load(Ordering::Relaxed)).unwrap_or(false);
        if is_cancelled() {
            return BrainReply::default();
        }

        if let Ok(mut f) = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.runtime_dir.join("brain_prompt.log"))
        {
            let _ = writeln!(f, "--- [{now_str}] ---\n{screen_log_note}{prompt}\n");
        }

        let mut guard = self.session.lock().unwrap();
        let mut out = if self.ensure_session_locked(&mut guard) {
            guard
                .as_mut()
                .and_then(|s| Self::send_turn_on(s, &prompt, cancel))
        } else {
            None
        };
        if out.is_none() {
            if let Some(mut s) = guard.take() {
                let _ = s.proc.kill();
            }
            if is_cancelled() {
                return BrainReply::default();
            }
            if self.ensure_session_locked(&mut guard) {
                out = guard
                    .as_mut()
                    .and_then(|s| Self::send_turn_on(s, &prompt, cancel));
            }
        }
        if let Some(s) = guard.as_ref() {
            if s.turns >= MAX_SESSION_TURNS {
                if let Some(mut old) = guard.take() {
                    let _ = old.proc.kill();
                }
            }
        }
        let mut reply = out.unwrap_or_else(|| BrainReply {
            reply: "Sorry, Antigravity session failed to respond.".to_string(),
            ..Default::default()
        });
        reply.used_screen = used_screen;
        reply
    }
}
