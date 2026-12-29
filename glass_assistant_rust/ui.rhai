// Editable UI script for Glass Assistant (Rhai).
// Core Rust code is frozen; only ui.rhai is editable.

fn ui_config() {
    #{
        orb_radius: 22.0,
        orb_offset_x: 22.0,
        orb_offset_y: 58.0,
        orb_r: 255.0,
        orb_g: 188.0,
        orb_b: 42.0,
        orb_shape: "circle",
        camera_size: 180.0,
        camera_offset_x: 22.0,
        camera_offset_y: 92.0,
        camera_shape: "circle",
        glow_enabled: true,
        glow_r: 255.0,
        glow_g: 188.0,
        glow_b: 42.0,
        glow_reach_ratio: 0.065,
        wrap_speed: 0.034,
        post_speech_fade_ms: 2500,
        toast_x: 70,
        toast_y: 110,
        toast_size: 16,
        toast_font: "Segoe UI",
        text_light_r: 255,
        text_light_g: 248,
        text_light_b: 235,
        text_dark_r: 22,
        text_dark_g: 20,
        text_dark_b: 18,
        word_ms: 170,
        pixel_ui: false,
    }
}

// Custom per-frame drawing hook. State `s` provides:
// s.w, s.h, s.time, s.mode ("idle"|"listening"|"thinking"|"speaking"),
// s.camera_on, s.level, s.hour, s.minute, s.second, s.time_str, s.date_str.
fn ui_draw(s) {
}
