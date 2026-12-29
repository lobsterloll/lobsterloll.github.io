use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::time::Instant;
use windows_sys::Win32::Foundation::RECT;

pub const SIDE_NOTE_W: i32 = 186;
pub const SIDE_NOTE_H: i32 = 160;

#[derive(Clone, Debug, Default, Deserialize)]
pub struct WidgetEditSpec {
    #[serde(default)]
    pub target: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub width: i32,
    #[serde(default)]
    pub height: i32,
    #[serde(default)]
    pub scientific: Option<bool>,
    #[serde(default)]
    pub add_buttons: Vec<String>,
    #[serde(default)]
    pub lines: Vec<String>,
    #[serde(default)]
    pub timer_secs: i32,
    #[serde(default)]
    pub side_note: String,
}

#[derive(Clone, Debug)]
pub enum WishKind {
    Calculator {
        display: String,
        acc: Option<f64>,
        pending_op: Option<char>,
        fresh_entry: bool,
        scientific: bool,
    },
    Timer {
        remaining_secs: i32,
        running: bool,
        last_step: Instant,
    },
    Converter {
        value: f64,
        mode_idx: usize,
    },
    Notes {
        text: String,
    },
    Custom {
        title: String,
        lines: Vec<String>,
    },
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct WidgetMoveSpec {
    #[serde(default)]
    pub target: String,
    #[serde(default)]
    pub position: String,
}

#[derive(Default, Serialize, Deserialize)]
struct WidgetPositionsFile {
    #[serde(default)]
    positions: HashMap<String, [i32; 2]>,
}

pub fn load_widget_positions(base: Option<&Path>) -> HashMap<String, (i32, i32)> {
    let Some(dir) = base else {
        return HashMap::new();
    };
    let Ok(raw) = fs::read_to_string(dir.join("widget_positions.json")) else {
        return HashMap::new();
    };
    let clean = raw.trim_start_matches('\u{feff}').trim();
    serde_json::from_str::<WidgetPositionsFile>(clean)
        .map(|f| {
            f.positions
                .into_iter()
                .map(|(k, v)| (k, (v[0], v[1])))
                .collect()
        })
        .unwrap_or_default()
}

pub fn save_widget_position(base: &Path, widget_id: &str, x: i32, y: i32) {
    let mut map: HashMap<String, [i32; 2]> = load_widget_positions(Some(base))
        .into_iter()
        .map(|(k, (px, py))| (k, [px, py]))
        .collect();
    map.insert(widget_id.to_string(), [x, y]);
    let _ = fs::create_dir_all(base);
    let data = WidgetPositionsFile { positions: map };
    if let Ok(json) = serde_json::to_string_pretty(&data) {
        let _ = fs::write(base.join("widget_positions.json"), json);
    }
}

pub fn find_free_widget_rect_near(
    pref_x: i32,
    pref_y: i32,
    w: i32,
    h: i32,
    work_w: i32,
    work_h: i32,
    occupied: &[RECT],
) -> RECT {
    let min_x = 24;
    let max_x = (work_w - w - 24).max(min_x);
    let min_y = 24;
    let max_y = (work_h - h - 48).max(min_y);
    let px = pref_x.clamp(min_x, max_x);
    let py = pref_y.clamp(min_y, max_y);
    let first = RECT {
        left: px,
        top: py,
        right: px + w,
        bottom: py + h,
    };
    if !occupied.iter().any(|o| rects_overlap(&first, o)) {
        return first;
    }
    for radius in (36..=900).step_by(36) {
        for (dx, dy) in [
            (0, radius),
            (0, -radius),
            (-radius, 0),
            (radius, 0),
            (-radius, radius),
            (radius, radius),
            (-radius, -radius),
            (radius, -radius),
        ] {
            let cx = (px + dx).clamp(min_x, max_x);
            let cy = (py + dy).clamp(min_y, max_y);
            let cand = RECT {
                left: cx,
                top: cy,
                right: cx + w,
                bottom: cy + h,
            };
            if !occupied.iter().any(|o| rects_overlap(&cand, o)) {
                return cand;
            }
        }
    }
    find_free_widget_rect(w, h, work_w, work_h, occupied)
}

pub fn resolve_named_spot(
    pos: &str,
    w: i32,
    h: i32,
    work_w: i32,
    work_h: i32,
    anchor: Option<RECT>,
    occupied: &[RECT],
) -> RECT {
    let p = pos.trim().to_lowercase();
    let (px, py) = if p.starts_with("under") || p.starts_with("below") {
        if let Some(a) = anchor {
            (a.left, a.bottom + 14)
        } else {
            ((work_w - w) / 2, (work_h - h) / 2 + 120)
        }
    } else if p.starts_with("above") {
        if let Some(a) = anchor {
            (a.left, a.top - h - 14)
        } else {
            ((work_w - w) / 2, 36)
        }
    } else if p.starts_with("beside") || p.starts_with("next_to") {
        if let Some(a) = anchor {
            if a.left - w - 16 >= 24 {
                (a.left - w - 16, a.top)
            } else {
                (a.right + 16, a.top)
            }
        } else {
            (work_w - w - 48, 44)
        }
    } else if p.contains("top") && p.contains("left") {
        (40, 44)
    } else if p.contains("top") && p.contains("right") {
        (work_w - w - 48, 44)
    } else if p.contains("bottom") && p.contains("left") {
        (40, work_h - h - 64)
    } else if p.contains("bottom") && p.contains("right") {
        (work_w - w - 48, work_h - h - 64)
    } else if p.contains("center") || p.contains("middle") {
        ((work_w - w) / 2, (work_h - h) / 2)
    } else if p.contains("left") {
        (40, (work_h - h) / 2)
    } else if p.contains("right") {
        (work_w - w - 48, (work_h - h) / 2)
    } else if p.contains("top") {
        ((work_w - w) / 2, 44)
    } else if p.contains("bottom") {
        ((work_w - w) / 2, work_h - h - 64)
    } else {
        return find_free_widget_rect(w, h, work_w, work_h, occupied);
    };
    find_free_widget_rect_near(px, py, w, h, work_w, work_h, occupied)
}

#[derive(Clone, Debug)]
pub struct WishWidget {
    pub id: String,
    pub custom_title: Option<String>,
    pub extra_buttons: Vec<String>,
    pub x: i32,
    pub y: i32,
    pub target_x: Option<i32>,
    pub target_y: Option<i32>,
    pub w: i32,
    pub h: i32,
    pub kind: WishKind,
    pub hovered: bool,
    pub dragging: bool,
    pub drag_off_x: i32,
    pub drag_off_y: i32,
    pub side_note_open: bool,
    pub side_note_text: String,
}

#[derive(Default, Serialize, Deserialize)]
struct SideNotesFile {
    #[serde(default)]
    notes: HashMap<String, String>,
}

pub fn load_side_notes(base: Option<&Path>) -> HashMap<String, String> {
    let Some(dir) = base else {
        return HashMap::new();
    };
    let Ok(raw) = fs::read_to_string(dir.join("widget_notes.json")) else {
        return HashMap::new();
    };
    let clean = raw.trim_start_matches('\u{feff}').trim();
    serde_json::from_str::<SideNotesFile>(clean)
        .map(|f| f.notes)
        .unwrap_or_default()
}

pub fn save_side_note(base: &Path, widget_id: &str, text: &str) {
    let mut map = load_side_notes(Some(base));
    if text.trim().is_empty() {
        map.remove(widget_id);
    } else {
        map.insert(widget_id.to_string(), text.to_string());
    }
    let _ = fs::create_dir_all(base);
    let data = SideNotesFile { notes: map };
    if let Ok(json) = serde_json::to_string_pretty(&data) {
        let _ = fs::write(base.join("widget_notes.json"), json);
    }
}

pub fn rects_overlap(a: &RECT, b: &RECT) -> bool {
    let pad = 12;
    a.left < b.right + pad
        && a.right + pad > b.left
        && a.top < b.bottom + pad
        && a.bottom + pad > b.top
}

pub fn find_free_widget_rect(
    w: i32,
    h: i32,
    work_w: i32,
    work_h: i32,
    occupied: &[RECT],
) -> RECT {
    let min_x = 48;
    let max_x = (work_w - w - 48).max(min_x);
    let min_y = 48;
    let max_y = (work_h - h - 90).max(min_y);

    // Try right-to-left columns, top-to-bottom
    let mut x = max_x;
    while x >= min_x {
        let mut y = min_y;
        while y <= max_y {
            let cand = RECT {
                left: x,
                top: y,
                right: x + w,
                bottom: y + h,
            };
            if !occupied.iter().any(|o| rects_overlap(&cand, o)) {
                return cand;
            }
            y += 40;
        }
        x -= (w + 24).min(180);
    }
    // Fallback offset if screen is crowded
    let shift = ((occupied.len() as i32) * 32) % 160;
    let fx = (min_x + shift).min(max_x);
    let fy = (min_y + shift).min(max_y);
    RECT {
        left: fx,
        top: fy,
        right: fx + w,
        bottom: fy + h,
    }
}

pub const CALC_LABELS: [&str; 20] = [
    "C", "⌫", "%", "÷", "7", "8", "9", "×", "4", "5", "6", "−", "1", "2", "3", "+", "±", "0", ".",
    "=",
];

pub const SCI_LABELS: [&str; 6] = ["sin", "cos", "tan", "√", "x²", "π"];

impl WishWidget {
    pub fn new_calculator(x: i32, y: i32, note: String) -> Self {
        Self {
            id: "calculator".to_string(),
            custom_title: None,
            extra_buttons: Vec::new(),
            x,
            y,
            target_x: None,
            target_y: None,
            w: 244,
            h: 312,
            kind: WishKind::Calculator {
                display: "0".to_string(),
                acc: None,
                pending_op: None,
                fresh_entry: true,
                scientific: false,
            },
            hovered: false,
            dragging: false,
            drag_off_x: 0,
            drag_off_y: 0,
            side_note_open: !note.trim().is_empty(),
            side_note_text: note,
        }
    }

    pub fn new_timer(x: i32, y: i32, secs: i32, note: String) -> Self {
        Self {
            id: "timer".to_string(),
            custom_title: None,
            extra_buttons: Vec::new(),
            x,
            y,
            target_x: None,
            target_y: None,
            w: 244,
            h: 168,
            kind: WishKind::Timer {
                remaining_secs: secs.max(60),
                running: false,
                last_step: Instant::now(),
            },
            hovered: false,
            dragging: false,
            drag_off_x: 0,
            drag_off_y: 0,
            side_note_open: !note.trim().is_empty(),
            side_note_text: note,
        }
    }

    pub fn new_converter(x: i32, y: i32, note: String) -> Self {
        Self {
            id: "converter".to_string(),
            custom_title: None,
            extra_buttons: Vec::new(),
            x,
            y,
            target_x: None,
            target_y: None,
            w: 256,
            h: 176,
            kind: WishKind::Converter {
                value: 1.0,
                mode_idx: 0,
            },
            hovered: false,
            dragging: false,
            drag_off_x: 0,
            drag_off_y: 0,
            side_note_open: !note.trim().is_empty(),
            side_note_text: note,
        }
    }

    pub fn new_notes(x: i32, y: i32, saved_text: String, note: String) -> Self {
        Self {
            id: "notes".to_string(),
            custom_title: None,
            extra_buttons: Vec::new(),
            x,
            y,
            target_x: None,
            target_y: None,
            w: 280,
            h: 220,
            kind: WishKind::Notes { text: saved_text },
            hovered: false,
            dragging: false,
            drag_off_x: 0,
            drag_off_y: 0,
            side_note_open: !note.trim().is_empty(),
            side_note_text: note,
        }
    }

    pub fn new_custom(id: String, title: String, lines: Vec<String>, x: i32, y: i32, note: String) -> Self {
        Self {
            id,
            custom_title: None,
            extra_buttons: Vec::new(),
            x,
            y,
            target_x: None,
            target_y: None,
            w: 260,
            h: 170,
            kind: WishKind::Custom { title, lines },
            hovered: false,
            dragging: false,
            drag_off_x: 0,
            drag_off_y: 0,
            side_note_open: !note.trim().is_empty(),
            side_note_text: note,
        }
    }

    pub fn rect(&self) -> RECT {
        RECT {
            left: self.x,
            top: self.y,
            right: self.x + self.w,
            bottom: self.y + self.h,
        }
    }

    pub fn side_note_rect(&self, work_w: i32) -> Option<RECT> {
        if !self.side_note_open {
            return None;
        }
        let rx = if self.x + self.w + 8 + SIDE_NOTE_W <= work_w - 20 {
            self.x + self.w + 8
        } else {
            (self.x - SIDE_NOTE_W - 8).max(20)
        };
        Some(RECT {
            left: rx,
            top: self.y,
            right: rx + SIDE_NOTE_W,
            bottom: self.y + SIDE_NOTE_H.min(self.h.max(140)),
        })
    }

    pub fn title(&self) -> &str {
        if let Some(ref ct) = self.custom_title {
            return ct.as_str();
        }
        match &self.kind {
            WishKind::Calculator { scientific, .. } => {
                if *scientific {
                    "SCIENTIFIC CALC"
                } else {
                    "CALCULATOR"
                }
            }
            WishKind::Timer { .. } => "TIMER",
            WishKind::Converter { .. } => "CONVERTER",
            WishKind::Notes { .. } => "NOTES",
            WishKind::Custom { title, .. } => title.as_str(),
        }
    }

    pub fn apply_edit(&mut self, spec: &WidgetEditSpec) -> Result<String, String> {
        // Validate everything BEFORE mutating self so broken edits keep old widget untouched.
        if spec.width < 0 || spec.height < 0 {
            return Err("Widget dimensions cannot be negative.".to_string());
        }
        if spec.width > 0 && !(180..=720).contains(&spec.width) {
            return Err(format!("Width {} is out of safe bounds (180..720).", spec.width));
        }
        if spec.height > 0 && !(120..=720).contains(&spec.height) {
            return Err(format!("Height {} is out of safe bounds (120..720).", spec.height));
        }
        if spec.timer_secs < 0 || spec.timer_secs > 86400 {
            return Err("Timer seconds must be between 1 and 86400.".to_string());
        }
        if spec.add_buttons.len() > 8 {
            return Err("Too many extra buttons (max 8).".to_string());
        }
        for b in &spec.add_buttons {
            if b.trim().is_empty() || b.len() > 12 {
                return Err(format!("Invalid button label '{}'.", b));
            }
        }

        let mut changes = Vec::new();
        if !spec.title.trim().is_empty() {
            let t = spec.title.trim().to_string();
            if let WishKind::Custom { ref mut title, .. } = self.kind {
                *title = t.clone();
            } else {
                self.custom_title = Some(t.clone());
            }
            changes.push(format!("title to {t}"));
        }
        if spec.width > 0 {
            self.w = spec.width;
            changes.push(format!("width to {}px", self.w));
        }
        if spec.height > 0 {
            self.h = spec.height;
            changes.push(format!("height to {}px", self.h));
        }
        if let Some(sci) = spec.scientific {
            if let WishKind::Calculator { ref mut scientific, .. } = self.kind {
                *scientific = sci;
                if sci {
                    self.w = self.w.max(296);
                    self.h = self.h.max(356);
                    changes.push("upgraded to scientific calculator".to_string());
                } else {
                    changes.push("switched to standard calculator".to_string());
                }
            } else {
                return Err("Only the calculator widget can be switched to scientific mode.".to_string());
            }
        }
        if !spec.add_buttons.is_empty() {
            for b in &spec.add_buttons {
                let clean = b.trim().to_string();
                if !self.extra_buttons.contains(&clean) {
                    self.extra_buttons.push(clean);
                }
            }
            self.h = self.h.max(356);
            changes.push(format!("added buttons ({})", spec.add_buttons.join(", ")));
        }
        if !spec.lines.is_empty() {
            if let WishKind::Custom { ref mut lines, .. } = self.kind {
                *lines = spec.lines.clone();
                changes.push("updated content".to_string());
            }
        }
        if spec.timer_secs > 0 {
            if let WishKind::Timer { ref mut remaining_secs, .. } = self.kind {
                *remaining_secs = spec.timer_secs;
                changes.push(format!("set timer to {}s", spec.timer_secs));
            }
        }
        if !spec.side_note.trim().is_empty() {
            self.side_note_open = true;
            self.side_note_text = spec.side_note.trim().to_string();
            changes.push("updated side note".to_string());
        }
        if changes.is_empty() {
            return Err("No valid widget changes were specified.".to_string());
        }
        Ok(changes.join(", "))
    }

    pub fn step_move(&mut self, dt: f32) {
        if self.dragging {
            self.target_x = None;
            self.target_y = None;
            return;
        }
        let k = (1.0 - (-14.0 * dt).exp()).clamp(0.08, 1.0);
        if let Some(tx) = self.target_x {
            let dx = tx - self.x;
            if dx.abs() <= 1 {
                self.x = tx;
                self.target_x = None;
            } else {
                self.x += (dx as f32 * k).round() as i32;
                if dx != 0 && self.x == tx - dx {
                    self.x += dx.signum();
                }
            }
        }
        if let Some(ty) = self.target_y {
            let dy = ty - self.y;
            if dy.abs() <= 1 {
                self.y = ty;
                self.target_y = None;
            } else {
                self.y += (dy as f32 * k).round() as i32;
                if dy != 0 && self.y == ty - dy {
                    self.y += dy.signum();
                }
            }
        }
    }

    pub fn step_timer(&mut self) {
        if let WishKind::Timer {
            remaining_secs,
            running,
            last_step,
        } = &mut self.kind
        {
            if *running && last_step.elapsed().as_secs() >= 1 {
                *last_step = Instant::now();
                if *remaining_secs > 0 {
                    *remaining_secs -= 1;
                } else {
                    *running = false;
                }
            }
        }
    }

    pub fn calc_press(&mut self, label: &str) {
        let WishKind::Calculator {
            display,
            acc,
            pending_op,
            fresh_entry,
            ..
        } = &mut self.kind
        else {
            return;
        };

        let cur_val = display.parse::<f64>().unwrap_or(0.0);
        let apply_op = |a: f64, b: f64, op: char| -> f64 {
            match op {
                '+' => a + b,
                '−' | '-' => a - b,
                '×' | '*' => a * b,
                '÷' | '/' => {
                    if b.abs() < 1e-12 {
                        0.0
                    } else {
                        a / b
                    }
                }
                '%' => a * (b / 100.0),
                _ => b,
            }
        };
        let fmt_num = |v: f64| -> String {
            if (v - v.round()).abs() < 1e-9 && v.abs() < 1e12 {
                format!("{}", v.round() as i64)
            } else {
                let s = format!("{v:.6}");
                s.trim_end_matches('0').trim_end_matches('.').to_string()
            }
        };

        match label {
            "C" => {
                *display = "0".to_string();
                *acc = None;
                *pending_op = None;
                *fresh_entry = true;
            }
            "⌫" => {
                if !*fresh_entry && display.len() > 1 {
                    display.pop();
                } else {
                    *display = "0".to_string();
                    *fresh_entry = true;
                }
            }
            "±" => {
                *display = fmt_num(-cur_val);
            }
            "." => {
                if *fresh_entry {
                    *display = "0.".to_string();
                    *fresh_entry = false;
                } else if !display.contains('.') {
                    display.push('.');
                }
            }
            "+" | "−" | "×" | "÷" | "%" => {
                let next_acc = if let (Some(a), Some(op)) = (*acc, *pending_op) {
                    if !*fresh_entry {
                        apply_op(a, cur_val, op)
                    } else {
                        a
                    }
                } else {
                    cur_val
                };
                *acc = Some(next_acc);
                *display = fmt_num(next_acc);
                *pending_op = label.chars().next();
                *fresh_entry = true;
            }
            "=" => {
                if let (Some(a), Some(op)) = (*acc, *pending_op) {
                    let res = apply_op(a, cur_val, op);
                    *display = fmt_num(res);
                    *acc = None;
                    *pending_op = None;
                    *fresh_entry = true;
                }
            }
            "sin" => {
                *display = fmt_num(cur_val.to_radians().sin());
                *fresh_entry = true;
            }
            "cos" => {
                *display = fmt_num(cur_val.to_radians().cos());
                *fresh_entry = true;
            }
            "tan" => {
                *display = fmt_num(cur_val.to_radians().tan());
                *fresh_entry = true;
            }
            "√" | "sqrt" => {
                *display = if cur_val >= 0.0 {
                    fmt_num(cur_val.sqrt())
                } else {
                    "0".to_string()
                };
                *fresh_entry = true;
            }
            "x²" | "sq" => {
                *display = fmt_num(cur_val * cur_val);
                *fresh_entry = true;
            }
            "π" | "pi" => {
                *display = fmt_num(std::f64::consts::PI);
                *fresh_entry = false;
            }
            "ln" => {
                *display = if cur_val > 0.0 {
                    fmt_num(cur_val.ln())
                } else {
                    "0".to_string()
                };
                *fresh_entry = true;
            }
            d if d.len() == 1 && d.chars().all(|c| c.is_ascii_digit()) => {
                if *fresh_entry || display == "0" {
                    *display = d.to_string();
                    *fresh_entry = false;
                } else if display.len() < 14 {
                    display.push_str(d);
                }
            }
            _ => {}
        }
    }

    pub fn calc_key_char(&mut self, ch: char) -> bool {
        if !matches!(self.kind, WishKind::Calculator { .. }) {
            return false;
        }
        let lbl = match ch {
            '0'..='9' => return {
                let mut s = [0u8; 4];
                let str_d = ch.encode_utf8(&mut s);
                self.calc_press(str_d);
                true
            },
            '.' => ".",
            '+' => "+",
            '-' => "−",
            '*' | 'x' | 'X' => "×",
            '/' => "÷",
            '%' => "%",
            '=' | '\r' | '\n' => "=",
            '\x08' => "⌫",
            'c' | 'C' => "C",
            _ => return false,
        };
        self.calc_press(lbl);
        true
    }

    pub fn button_rects(&self) -> Vec<(RECT, String)> {
        let mut out = Vec::new();
        match &self.kind {
            WishKind::Calculator { scientific, .. } => {
                let pad = 12;
                let top = self.y + 88;
                let gap = 6;
                let inner_w = (self.w - pad * 2).max(160);
                let mut cur_top = top;
                if *scientific {
                    let cols = SCI_LABELS.len() as i32;
                    let sbw = ((inner_w - gap * (cols - 1)) / cols).max(32);
                    for (i, &lbl) in SCI_LABELS.iter().enumerate() {
                        let bx = self.x + pad + (i as i32) * (sbw + gap);
                        out.push((
                            RECT {
                                left: bx,
                                top: cur_top,
                                right: bx + sbw,
                                bottom: cur_top + 32,
                            },
                            lbl.to_string(),
                        ));
                    }
                    cur_top += 38;
                }
                let bw = ((inner_w - gap * 3) / 4).max(36);
                let bh = 38;
                for (i, &lbl) in CALC_LABELS.iter().enumerate() {
                    let col = (i % 4) as i32;
                    let row = (i / 4) as i32;
                    let bx = self.x + pad + col * (bw + gap);
                    let by = cur_top + row * (bh + gap);
                    out.push((
                        RECT {
                            left: bx,
                            top: by,
                            right: bx + bw,
                            bottom: by + bh,
                        },
                        lbl.to_string(),
                    ));
                }
                if !self.extra_buttons.is_empty() {
                    let ex_top = cur_top + 5 * (bh + gap);
                    let cols = self.extra_buttons.len().min(4) as i32;
                    let ebw = ((inner_w - gap * (cols - 1)) / cols).max(36);
                    for (i, lbl) in self.extra_buttons.iter().take(4).enumerate() {
                        let bx = self.x + pad + (i as i32) * (ebw + gap);
                        out.push((
                            RECT {
                                left: bx,
                                top: ex_top,
                                right: bx + ebw,
                                bottom: ex_top + 32,
                            },
                            lbl.clone(),
                        ));
                    }
                }
            }
            WishKind::Timer { running, .. } => {
                let labels = ["+1m", "+5m", if *running { "Pause" } else { "Start" }, "Reset"];
                let top = self.y + 112;
                for (i, lbl) in labels.iter().enumerate() {
                    let bx = self.x + 12 + (i as i32) * 56;
                    out.push((
                        RECT {
                            left: bx,
                            top,
                            right: bx + 50,
                            bottom: top + 34,
                        },
                        (*lbl).to_string(),
                    ));
                }
            }
            WishKind::Converter { .. } => {
                let labels = ["+1", "+10", "Swap", "Reset"];
                let top = self.y + 118;
                for (i, lbl) in labels.iter().enumerate() {
                    let bx = self.x + 12 + (i as i32) * 59;
                    out.push((
                        RECT {
                            left: bx,
                            top,
                            right: bx + 53,
                            bottom: top + 34,
                        },
                        (*lbl).to_string(),
                    ));
                }
            }
            WishKind::Custom { .. } | WishKind::Notes { .. } => {}
        }
        out
    }

    pub fn handle_button_click(&mut self, lx: i32, ly: i32) -> bool {
        let rects = self.button_rects();
        for (r, lbl) in rects {
            if lx >= r.left && lx <= r.right && ly >= r.top && ly <= r.bottom {
                match &mut self.kind {
                    WishKind::Calculator { .. } => self.calc_press(&lbl),
                    WishKind::Timer {
                        remaining_secs,
                        running,
                        last_step,
                    } => match lbl.as_str() {
                        "+1m" => *remaining_secs += 60,
                        "+5m" => *remaining_secs += 300,
                        "Start" => {
                            *running = true;
                            *last_step = Instant::now();
                        }
                        "Pause" => *running = false,
                        "Reset" => {
                            *running = false;
                            *remaining_secs = 300;
                        }
                        _ => {}
                    },
                    WishKind::Converter { value, mode_idx } => match lbl.as_str() {
                        "+1" => *value += 1.0,
                        "+10" => *value += 10.0,
                        "Swap" => *mode_idx = (*mode_idx + 1) % 4,
                        "Reset" => *value = 1.0,
                        _ => {}
                    },
                    WishKind::Custom { .. } | WishKind::Notes { .. } => {}
                }
                return true;
            }
        }
        false
    }
}
