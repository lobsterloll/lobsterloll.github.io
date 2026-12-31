# Glass Assistant (Rust)

A lightweight, borderless Windows desktop voice, screen, and camera assistant built in Rust.

## Requirements
- Windows 10/11
- Your own **Google Antigravity** sign-in (`agy.exe` installed and signed in — no shared API key is included)
- Microphone (and webcam for camera features). Speech recognition uses built-in Windows Speech Recognition by default (keyless), or you can optionally place your own Google Speech API key in `GLASS_GOOGLE_STT_KEY` or `stt_key.txt` inside your chosen customization save folder.

## Quick Start
1. Extract this ZIP to a folder of your choice.
2. Make sure `ui.rhai`, `glass_ai.bin`, and `glass_ai.json` sit next to `glass_assistant_rust.exe` (keeping `glass_ai.bin` + `glass_ai.json` beside the exe enables the instant local AI lane).
3. Double-click `glass_assistant_rust.exe`. A small breathing golden orb appears in the bottom-right corner.
4. Press **F8** to wake the assistant (golden light wraps the screen border, playing media auto-pauses, and it listens to your voice).
5. Speak naturally. Press **F8** mid-reply or mid-task to interrupt and add to your current goal, or press **Esc** / say *"turn back into a dot"* / *"play the movie"* to return to the orb.

## Features
- **Tiny Local Glass AI (Default ON)**: Built-in 32-intent local model (`glass_ai.bin` + `glass_ai.json`) routes simple commands (open/close app, widgets, media, volume, weather, camera, mode switches) locally in microseconds, with a negation guard (`don't`/`not`/`never`/`no`/`can't`/`won't`) and automatic Gemini fallback for complex tasks.
- **Pilot Safety (Default ON)**: Hard confirmation gate before risky actions (deleting files, emptying Recycle Bin, uninstalling, closing apps, system settings, power, sending, buying, credentials block). Shows the exact target in a floating confirmation card with clickable **Yes**/**No**, voice yes/no, and instant **Esc** stop.
- **Separate Golden Assistant Cursor (Default ON)**: Moves and clicks independently without hijacking your physical Windows mouse cursor. Uses verified window focus, hover/press timing, multi-step verification, and UIA/URL/keyboard fallbacks for browsers (honest limit: games and elevated/admin apps require the real physical mouse).
- **Phone Companion (Default OFF)**: Serves a minimal golden dark remote page on your home Wi-Fi LAN only (no internet exposure). Right-click the tray icon -> **Phone companion** (or say *"phone companion on"*), scan the QR code or open `http://<LAN-IP>:8765` on your phone on the same Wi-Fi, and enter the 6-digit code (expires in 5m). Supports commands (same pipeline + Pilot safety), quick buttons, and Yes/No Pilot confirmation; say *"unpair phone"* to revoke.
- **Clipboard & Files**: Ask *"what did I copy"*, *"summarize what I copied"*, *"rewrite this nicer"* (updates clipboard only when asked), describe copied images, or name copied files (refuses to read password-like secrets aloud). Search Desktop, Documents, Downloads, Pictures, and `D:\github` with *"find my homework pdf"* or *"where is ..."*, click or say *"open the first one"*, and *"summarize this file"* for text/docx/pdf.
- **Golden Holy-Light UI (Taskbar-Safe)**: Breathing corner orb (orb-only idle screen), smooth work-area border wrap/unwrap animation above the Windows taskbar, speech-synced glow pulsing, yellow live speech subtitles for your words, and non-overlapping adaptive word-by-word reply text. Visible in screenshots by default (toggle with *"hide from screenshots"* / *"show in screenshots"* or tray menu).
- **Secretary, News & Gmail/Calendar Widgets**: Ask *"show me today's news"*, *"check my email"*, *"what's on my calendar"*, or *"morning briefing"*. News and email cards coexist as minimal floating cards with an embedded WebView2 browser (clickable & keyboard-focusable), plus voice reminders and notes.
- **Interactive Wish Widgets & Side Notes**: Say *"make me a calculator"*, *"make me a timer"*, *"make me a converter"*, or *"make me a notes widget"*. Drag, type, edit live by voice (*"make the calculator scientific"*), move/arrange (*"put email under news"*), or attach persistent side notes. Widgets disappear when returning to the orb.
- **Math Drawing & 5-Second Weather Effects**: Say *"explain this math"* to draw step-by-step equations and diagrams synced with speech. Asking about the weather (or *"show sunny"* / *"show rain"*) plays a 5-second full-screen weather effect (*"weather stronger/weaker/off"*).
- **Optional Wake Word & Voice ID**: Off by default on fresh install. Enable hands-free *"Hey Glass"* wake word or enroll Voice ID (*"learn my voice"*) from voice or the golden tray icon.
- **Voice, Situational Stay-Awake & Fast-Lane**: Streamed sentence-by-sentence voice output, generous listening pauses, and situational stay-awake. Includes instant 0-second commands for time/date, opening apps, media pause/resume, dismissal, and game movement.
- **Screen Vision, Camera Eye & `ui.rhai` Profiles**: Sees your screen when asked, circular camera eye with pointing & object highlights (off by default, auto-disables on idle), programmable `ui.rhai` self-editing (with optional Pixel UI mode), and voice-managed profiles stored in your chosen save folder.
