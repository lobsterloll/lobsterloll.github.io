# Glass Assistant (Rust)

A lightweight, borderless Windows desktop voice, screen, and camera assistant built in Rust.

## Requirements
- Windows 10/11
- Your own **Google Antigravity** sign-in (`agy.exe` installed and signed in — no shared API key is included)
- Microphone (and webcam for camera features). Speech recognition uses built-in Windows Speech Recognition by default (keyless), or you can optionally place your own Google Speech API key in `GLASS_GOOGLE_STT_KEY` or `stt_key.txt` inside your chosen customization save folder.

## Quick Start
1. Extract this ZIP to a folder of your choice.
2. Make sure `ui.rhai` sits next to `glass_assistant_rust.exe`.
3. Double-click `glass_assistant_rust.exe`. A small breathing golden orb appears in the bottom-right corner.
4. Press **F8** to wake the assistant (golden light wraps the screen border, playing media auto-pauses, and it listens to your voice).
5. Speak naturally. Press **F8** mid-reply or mid-task to interrupt and add to your current goal, or press **Esc** / say *"turn back into a dot"* / *"play the movie"* to return to the orb.

## Features
- **Golden Holy-Light UI (Taskbar-Safe)**: Breathing corner orb (orb-only idle screen), smooth work-area border wrap/unwrap animation above the Windows taskbar, speech-synced glow pulsing, yellow live speech subtitles for your words, and non-overlapping adaptive word-by-word reply text. Visible in screenshots by default (toggle with *"hide from screenshots"* / *"show in screenshots"* or tray menu).
- **Secretary, News & Gmail/Calendar Widgets**: Ask *"show me today's news"*, *"check my email"*, *"what's on my calendar"*, or *"morning briefing"*. News and email cards coexist as minimal floating cards with an embedded WebView2 browser (clickable & keyboard-focusable), plus voice reminders and notes.
- **Interactive Wish Widgets & Side Notes**: Say *"make me a calculator"*, *"make me a timer"*, *"make me a converter"*, or *"make me a notes widget"*. Drag, type, edit live by voice (*"make the calculator scientific"*), move/arrange (*"put email under news"*), or attach persistent side notes. Widgets disappear when returning to the orb.
- **Math Drawing & 5-Second Weather Effects**: Say *"explain this math"* to draw step-by-step equations and diagrams synced with speech. Asking about the weather (or *"show sunny"* / *"show rain"*) plays a 5-second full-screen weather effect (*"weather stronger/weaker/off"*).
- **Optional Wake Word & Voice ID**: Off by default on fresh install. Enable hands-free *"Hey Glass"* wake word or enroll Voice ID (*"learn my voice"*) from voice or the golden tray icon.
- **Voice, Situational Stay-Awake & Fast-Lane**: Streamed sentence-by-sentence voice output, generous listening pauses, and situational stay-awake. Includes instant 0-second commands for time/date, opening apps, media pause/resume, dismissal, and game movement.
- **Screen Vision, Camera Eye & `ui.rhai` Profiles**: Sees your screen when asked, circular camera eye with pointing & object highlights (off by default, auto-disables on idle), programmable `ui.rhai` self-editing (with optional Pixel UI mode), and voice-managed profiles stored in your chosen save folder.
