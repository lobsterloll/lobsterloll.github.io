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
5. Speak naturally. Press **F8** again or say *"turn back into a dot"* / *"bye"* to return to the orb.

## Features
- **Golden Holy-Light UI**: Breathing corner orb, smooth border wrap/unwrap animation, speech-synced glow pulsing, and adaptive word-by-word floating text with no background box.
- **Voice & Fast-Lane**: Streamed sentence-by-sentence voice output + instant 0-second commands for time/date, opening apps, media pause/resume, dismissal, and game movement (`walk`, `sprint`, `jump`, `sneak`, `keep mining`, `turn left/right/around`, `look up/down`, `open/close inventory`, `stop`).
- **Screen Vision & Computer Control**: Sees your screen when you ask about open windows, pages, apps, or videos, and controls mouse/keyboard/camera smoothly.
- **Camera Eye & Privacy**: Off by default. Say *"look at me"* or *"camera on"* to open the circular camera preview with pointing ring and colored object highlights, or *"leave the camera there"* to keep it open when returning to the orb. Normally auto-disables on return to orb.
- **Programmable Self-Editing (`ui.rhai`) & Profiles**: Ask by voice to customize colors, sizes, shapes, or draw custom widgets/shapes (`"make a diamond in the middle of my screen"`, `"make a small clock widget"`). Before your first save, it asks where to store your customizations (`DataDir`) and lets you save, discard, switch, list, or reset profiles by voice.
