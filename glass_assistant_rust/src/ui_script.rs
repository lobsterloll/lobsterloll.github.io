use chrono::Local;
use rhai::{Array, Dynamic, Engine, Map, Scope, AST};
use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::rc::Rc;
use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, CreateFontW,
    DIB_RGB_COLORS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_TOP, DeleteDC, DeleteObject, DrawTextW,
    FW_BOLD, HBITMAP, HDC, HFONT, HGDIOBJ, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};

#[derive(Clone)]
pub struct UiConfig {
    pub orb_radius: f32,
    pub orb_offset_x: f32,
    pub orb_offset_y: f32,
    pub orb_shape: String,
    pub camera_size: f32,
    pub camera_offset_x: f32,
    pub camera_offset_y: f32,
    pub camera_shape: String,
    pub glow_enabled: bool,
    pub orb_rgb: [f32; 3],
    pub glow_rgb: [f32; 3],
    pub glow_reach_ratio: f32,
    pub wrap_speed: f32,
    pub post_speech_fade_ms: u64,
    pub toast_x: i32,
    pub toast_y: i32,
    pub toast_size: i32,
    pub toast_font: String,
    pub text_light_rgb: [u8; 3],
    pub text_dark_rgb: [u8; 3],
    pub word_ms: u64,
    pub pixel_ui: bool,
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            orb_radius: 22.0,
            orb_offset_x: 22.0,
            orb_offset_y: 58.0,
            orb_shape: "circle".to_string(),
            camera_size: 180.0,
            camera_offset_x: 22.0,
            camera_offset_y: 92.0,
            camera_shape: "circle".to_string(),
            glow_enabled: true,
            orb_rgb: [255.0, 188.0, 42.0],
            glow_rgb: [255.0, 188.0, 42.0],
            glow_reach_ratio: 0.065,
            wrap_speed: 0.034,
            post_speech_fade_ms: 2500,
            toast_x: 70,
            toast_y: 110,
            toast_size: 16,
            toast_font: "Segoe UI".to_string(),
            text_light_rgb: [255, 248, 235],
            text_dark_rgb: [22, 20, 18],
            word_ms: 170,
            pixel_ui: false,
        }
    }
}

#[derive(Clone, Debug)]
pub enum DrawCmd {
    Circle {
        cx: f32,
        cy: f32,
        r: f32,
        color: [u8; 4],
        glow_px: f32,
    },
    Ring {
        cx: f32,
        cy: f32,
        r: f32,
        thickness: f32,
        start_deg: f32,
        end_deg: f32,
        color: [u8; 4],
        glow_px: f32,
    },
    Rect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        rot: f32,
        color: [u8; 4],
        glow_px: f32,
    },
    RoundRect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        color: [u8; 4],
        glow_px: f32,
    },
    Triangle {
        cx: f32,
        cy: f32,
        size: f32,
        rot: f32,
        color: [u8; 4],
        glow_px: f32,
    },
    Diamond {
        cx: f32,
        cy: f32,
        w: f32,
        h: f32,
        rot: f32,
        color: [u8; 4],
        glow_px: f32,
    },
    Polygon {
        pts: Vec<[f32; 2]>,
        color: [u8; 4],
        glow_px: f32,
    },
    Line {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        thickness: f32,
        color: [u8; 4],
        glow_px: f32,
    },
    Text {
        x: f32,
        y: f32,
        text: String,
        size: i32,
        color: [u8; 4],
        shadow_px: f32,
    },
}

pub struct UiProgram {
    pub config: UiConfig,
    pub src: String,
    engine: Engine,
    ast: AST,
    cmds: Rc<RefCell<Vec<DrawCmd>>>,
    pub has_draw: bool,
}

fn unpack_rgba(c: i64) -> [u8; 4] {
    let u = c as u32;
    [
        ((u >> 16) & 0xFF) as u8,
        ((u >> 8) & 0xFF) as u8,
        (u & 0xFF) as u8,
        ((u >> 24) & 0xFF) as u8,
    ]
}

fn pack_rgba(r: i64, g: i64, b: i64, a: i64) -> i64 {
    let rr = r.clamp(0, 255) as u32;
    let gg = g.clamp(0, 255) as u32;
    let bb = b.clamp(0, 255) as u32;
    let aa = a.clamp(0, 255) as u32;
    ((aa << 24) | (rr << 16) | (gg << 8) | bb) as i64
}

fn dyn_to_f64(v: &Dynamic) -> f64 {
    v.as_float()
        .or_else(|_| v.as_int().map(|x| x as f64))
        .unwrap_or(0.0)
}

fn dyn_to_f32(v: &Dynamic) -> f32 {
    dyn_to_f64(v) as f32
}

fn dyn_to_i64(v: &Dynamic) -> i64 {
    v.as_int()
        .or_else(|_| v.as_float().map(|x| x as i64))
        .unwrap_or(0)
}

fn build_sandboxed_engine(cmds: &Rc<RefCell<Vec<DrawCmd>>>) -> Engine {
    let mut engine = Engine::new();
    engine.disable_symbol("eval");
    engine.set_max_operations(60_000);
    engine.set_max_expr_depths(32, 32);
    engine.set_max_call_levels(16);
    engine.set_max_array_size(256);
    engine.set_max_string_size(4096);

    engine.register_fn("rgb", |r: Dynamic, g: Dynamic, b: Dynamic| -> i64 {
        pack_rgba(dyn_to_i64(&r), dyn_to_i64(&g), dyn_to_i64(&b), 255)
    });
    engine.register_fn(
        "rgba",
        |r: Dynamic, g: Dynamic, b: Dynamic, a: Dynamic| -> i64 {
            pack_rgba(
                dyn_to_i64(&r),
                dyn_to_i64(&g),
                dyn_to_i64(&b),
                dyn_to_i64(&a),
            )
        },
    );
    engine.register_fn("clamp", |x: Dynamic, lo: Dynamic, hi: Dynamic| -> f64 {
        let lo_v = dyn_to_f64(&lo);
        let hi_v = dyn_to_f64(&hi).max(lo_v);
        dyn_to_f64(&x).clamp(lo_v, hi_v)
    });
    engine.register_fn("lerp", |a: Dynamic, b: Dynamic, t: Dynamic| -> f64 {
        let av = dyn_to_f64(&a);
        av + (dyn_to_f64(&b) - av) * dyn_to_f64(&t)
    });

    let c = Rc::clone(cmds);
    engine.register_fn(
        "draw_circle",
        move |cx: Dynamic, cy: Dynamic, r: Dynamic, color: Dynamic, glow_px: Dynamic| {
            let mut v = c.borrow_mut();
            if v.len() < 128 {
                v.push(DrawCmd::Circle {
                    cx: dyn_to_f32(&cx),
                    cy: dyn_to_f32(&cy),
                    r: dyn_to_f32(&r).clamp(1.0, 1200.0),
                    color: unpack_rgba(dyn_to_i64(&color)),
                    glow_px: dyn_to_f32(&glow_px).clamp(0.0, 48.0),
                });
            }
        },
    );
    let c = Rc::clone(cmds);
    engine.register_fn(
        "draw_circle",
        move |cx: Dynamic, cy: Dynamic, r: Dynamic, color: Dynamic| {
            let mut v = c.borrow_mut();
            if v.len() < 128 {
                v.push(DrawCmd::Circle {
                    cx: dyn_to_f32(&cx),
                    cy: dyn_to_f32(&cy),
                    r: dyn_to_f32(&r).clamp(1.0, 1200.0),
                    color: unpack_rgba(dyn_to_i64(&color)),
                    glow_px: 10.0,
                });
            }
        },
    );

    let c = Rc::clone(cmds);
    engine.register_fn(
        "draw_ring",
        move |cx: Dynamic,
              cy: Dynamic,
              r: Dynamic,
              thickness: Dynamic,
              start_deg: Dynamic,
              end_deg: Dynamic,
              color: Dynamic,
              glow_px: Dynamic| {
            let mut v = c.borrow_mut();
            if v.len() < 128 {
                v.push(DrawCmd::Ring {
                    cx: dyn_to_f32(&cx),
                    cy: dyn_to_f32(&cy),
                    r: dyn_to_f32(&r).clamp(2.0, 1200.0),
                    thickness: dyn_to_f32(&thickness).clamp(1.0, 80.0),
                    start_deg: dyn_to_f32(&start_deg),
                    end_deg: dyn_to_f32(&end_deg),
                    color: unpack_rgba(dyn_to_i64(&color)),
                    glow_px: dyn_to_f32(&glow_px).clamp(0.0, 48.0),
                });
            }
        },
    );

    let c = Rc::clone(cmds);
    engine.register_fn(
        "draw_rect",
        move |x: Dynamic,
              y: Dynamic,
              w: Dynamic,
              h: Dynamic,
              rot: Dynamic,
              color: Dynamic,
              glow_px: Dynamic| {
            let mut v = c.borrow_mut();
            if v.len() < 128 {
                v.push(DrawCmd::Rect {
                    x: dyn_to_f32(&x),
                    y: dyn_to_f32(&y),
                    w: dyn_to_f32(&w).clamp(1.0, 3000.0),
                    h: dyn_to_f32(&h).clamp(1.0, 3000.0),
                    rot: dyn_to_f32(&rot),
                    color: unpack_rgba(dyn_to_i64(&color)),
                    glow_px: dyn_to_f32(&glow_px).clamp(0.0, 48.0),
                });
            }
        },
    );

    let c = Rc::clone(cmds);
    engine.register_fn(
        "draw_round_rect",
        move |x: Dynamic,
              y: Dynamic,
              w: Dynamic,
              h: Dynamic,
              radius: Dynamic,
              color: Dynamic,
              glow_px: Dynamic| {
            let mut v = c.borrow_mut();
            if v.len() < 128 {
                v.push(DrawCmd::RoundRect {
                    x: dyn_to_f32(&x),
                    y: dyn_to_f32(&y),
                    w: dyn_to_f32(&w).clamp(1.0, 3000.0),
                    h: dyn_to_f32(&h).clamp(1.0, 3000.0),
                    radius: dyn_to_f32(&radius).clamp(0.0, 200.0),
                    color: unpack_rgba(dyn_to_i64(&color)),
                    glow_px: dyn_to_f32(&glow_px).clamp(0.0, 48.0),
                });
            }
        },
    );

    let c = Rc::clone(cmds);
    engine.register_fn(
        "draw_triangle",
        move |cx: Dynamic,
              cy: Dynamic,
              size: Dynamic,
              rot: Dynamic,
              color: Dynamic,
              glow_px: Dynamic| {
            let mut v = c.borrow_mut();
            if v.len() < 128 {
                v.push(DrawCmd::Triangle {
                    cx: dyn_to_f32(&cx),
                    cy: dyn_to_f32(&cy),
                    size: dyn_to_f32(&size).clamp(2.0, 1200.0),
                    rot: dyn_to_f32(&rot),
                    color: unpack_rgba(dyn_to_i64(&color)),
                    glow_px: dyn_to_f32(&glow_px).clamp(0.0, 48.0),
                });
            }
        },
    );

    let c = Rc::clone(cmds);
    engine.register_fn(
        "draw_diamond",
        move |cx: Dynamic,
              cy: Dynamic,
              w: Dynamic,
              h: Dynamic,
              rot: Dynamic,
              color: Dynamic,
              glow_px: Dynamic| {
            let mut v = c.borrow_mut();
            if v.len() < 128 {
                v.push(DrawCmd::Diamond {
                    cx: dyn_to_f32(&cx),
                    cy: dyn_to_f32(&cy),
                    w: dyn_to_f32(&w).clamp(2.0, 1500.0),
                    h: dyn_to_f32(&h).clamp(2.0, 1500.0),
                    rot: dyn_to_f32(&rot),
                    color: unpack_rgba(dyn_to_i64(&color)),
                    glow_px: dyn_to_f32(&glow_px).clamp(0.0, 48.0),
                });
            }
        },
    );
    let c = Rc::clone(cmds);
    engine.register_fn(
        "draw_diamond",
        move |cx: Dynamic, cy: Dynamic, w: Dynamic, h: Dynamic, color: Dynamic| {
            let mut v = c.borrow_mut();
            if v.len() < 128 {
                v.push(DrawCmd::Diamond {
                    cx: dyn_to_f32(&cx),
                    cy: dyn_to_f32(&cy),
                    w: dyn_to_f32(&w).clamp(2.0, 1500.0),
                    h: dyn_to_f32(&h).clamp(2.0, 1500.0),
                    rot: 0.0,
                    color: unpack_rgba(dyn_to_i64(&color)),
                    glow_px: 12.0,
                });
            }
        },
    );

    let c = Rc::clone(cmds);
    engine.register_fn(
        "draw_polygon",
        move |points: Array, color: Dynamic, glow_px: Dynamic| {
            let mut pts = Vec::with_capacity(points.len().min(64));
            for item in points.into_iter().take(64) {
                if let Ok(pair) = item.into_array() {
                    if pair.len() >= 2 {
                        pts.push([dyn_to_f32(&pair[0]), dyn_to_f32(&pair[1])]);
                    }
                }
            }
            if pts.len() >= 3 {
                let mut v = c.borrow_mut();
                if v.len() < 128 {
                    v.push(DrawCmd::Polygon {
                        pts,
                        color: unpack_rgba(dyn_to_i64(&color)),
                        glow_px: dyn_to_f32(&glow_px).clamp(0.0, 48.0),
                    });
                }
            }
        },
    );

    let c = Rc::clone(cmds);
    engine.register_fn(
        "draw_line",
        move |x1: Dynamic,
              y1: Dynamic,
              x2: Dynamic,
              y2: Dynamic,
              thickness: Dynamic,
              color: Dynamic,
              glow_px: Dynamic| {
            let mut v = c.borrow_mut();
            if v.len() < 128 {
                v.push(DrawCmd::Line {
                    x1: dyn_to_f32(&x1),
                    y1: dyn_to_f32(&y1),
                    x2: dyn_to_f32(&x2),
                    y2: dyn_to_f32(&y2),
                    thickness: dyn_to_f32(&thickness).clamp(1.0, 80.0),
                    color: unpack_rgba(dyn_to_i64(&color)),
                    glow_px: dyn_to_f32(&glow_px).clamp(0.0, 48.0),
                });
            }
        },
    );

    let c = Rc::clone(cmds);
    engine.register_fn(
        "draw_text",
        move |x: Dynamic,
              y: Dynamic,
              text: String,
              size: Dynamic,
              color: Dynamic,
              shadow_px: Dynamic| {
            let mut v = c.borrow_mut();
            if v.len() < 128 && !text.is_empty() {
                v.push(DrawCmd::Text {
                    x: dyn_to_f32(&x),
                    y: dyn_to_f32(&y),
                    text,
                    size: (dyn_to_i64(&size) as i32).clamp(10, 96),
                    color: unpack_rgba(dyn_to_i64(&color)),
                    shadow_px: dyn_to_f32(&shadow_px).clamp(0.0, 12.0),
                });
            }
        },
    );
    let c = Rc::clone(cmds);
    engine.register_fn(
        "draw_text",
        move |x: Dynamic, y: Dynamic, text: String, size: Dynamic, color: Dynamic| {
            let mut v = c.borrow_mut();
            if v.len() < 128 && !text.is_empty() {
                v.push(DrawCmd::Text {
                    x: dyn_to_f32(&x),
                    y: dyn_to_f32(&y),
                    text,
                    size: (dyn_to_i64(&size) as i32).clamp(10, 96),
                    color: unpack_rgba(dyn_to_i64(&color)),
                    shadow_px: 2.0,
                });
            }
        },
    );

    engine
}

fn parse_config_from_map(map: &Map) -> UiConfig {
    let mut cfg = UiConfig::default();
    let get_f = |k: &str, d: f32| -> f32 {
        map.get(k)
            .and_then(|v| {
                v.as_float()
                    .ok()
                    .map(|x| x as f32)
                    .or_else(|| v.as_int().ok().map(|x| x as f32))
            })
            .unwrap_or(d)
    };
    let get_i = |k: &str, d: i32| -> i32 {
        map.get(k)
            .and_then(|v| {
                v.as_int()
                    .ok()
                    .map(|x| x as i32)
                    .or_else(|| v.as_float().ok().map(|x| x as i32))
            })
            .unwrap_or(d)
    };
    let get_shape = |k: &str, d: &str, allow_rect: bool| -> String {
        let s = map
            .get(k)
            .and_then(|v| v.clone().into_string().ok())
            .unwrap_or_else(|| d.to_string())
            .trim()
            .to_lowercase();
        if matches!(s.as_str(), "circle" | "triangle" | "square")
            || (allow_rect && s == "rectangle")
        {
            s
        } else {
            d.to_string()
        }
    };

    cfg.orb_radius = get_f("orb_radius", cfg.orb_radius).clamp(8.0, 60.0);
    cfg.orb_offset_x = get_f("orb_offset_x", cfg.orb_offset_x).clamp(8.0, 400.0);
    cfg.orb_offset_y = get_f("orb_offset_y", cfg.orb_offset_y).clamp(8.0, 400.0);
    cfg.orb_shape = get_shape("orb_shape", &cfg.orb_shape, false);
    cfg.camera_size = get_f("camera_size", cfg.camera_size).clamp(100.0, 360.0);
    cfg.camera_offset_x = get_f("camera_offset_x", cfg.camera_offset_x).clamp(8.0, 400.0);
    cfg.camera_offset_y = get_f("camera_offset_y", cfg.camera_offset_y).clamp(8.0, 400.0);
    cfg.camera_shape = get_shape("camera_shape", &cfg.camera_shape, true);
    cfg.glow_enabled = map
        .get("glow_enabled")
        .and_then(|v| v.as_bool().ok())
        .unwrap_or(cfg.glow_enabled);
    cfg.orb_rgb = [
        get_f("orb_r", cfg.orb_rgb[0]).clamp(0.0, 255.0),
        get_f("orb_g", cfg.orb_rgb[1]).clamp(0.0, 255.0),
        get_f("orb_b", cfg.orb_rgb[2]).clamp(0.0, 255.0),
    ];
    cfg.glow_rgb = [
        get_f("glow_r", cfg.glow_rgb[0]).clamp(0.0, 255.0),
        get_f("glow_g", cfg.glow_rgb[1]).clamp(0.0, 255.0),
        get_f("glow_b", cfg.glow_rgb[2]).clamp(0.0, 255.0),
    ];
    cfg.glow_reach_ratio = get_f("glow_reach_ratio", cfg.glow_reach_ratio).clamp(0.02, 0.20);
    cfg.wrap_speed = get_f("wrap_speed", cfg.wrap_speed).clamp(0.01, 0.12);
    cfg.post_speech_fade_ms =
        get_i("post_speech_fade_ms", cfg.post_speech_fade_ms as i32).clamp(400, 10000) as u64;
    cfg.toast_x = get_i("toast_x", cfg.toast_x).clamp(10, 1600);
    cfg.toast_y = get_i("toast_y", cfg.toast_y).clamp(10, 900);
    cfg.toast_size = get_i("toast_size", cfg.toast_size).clamp(12, 48);
    if let Some(s) = map
        .get("toast_font")
        .and_then(|v| v.clone().into_string().ok())
    {
        if !s.trim().is_empty() {
            cfg.toast_font = s;
        }
    }
    cfg.text_light_rgb = [
        get_i("text_light_r", cfg.text_light_rgb[0] as i32).clamp(0, 255) as u8,
        get_i("text_light_g", cfg.text_light_rgb[1] as i32).clamp(0, 255) as u8,
        get_i("text_light_b", cfg.text_light_rgb[2] as i32).clamp(0, 255) as u8,
    ];
    cfg.text_dark_rgb = [
        get_i("text_dark_r", cfg.text_dark_rgb[0] as i32).clamp(0, 255) as u8,
        get_i("text_dark_g", cfg.text_dark_rgb[1] as i32).clamp(0, 255) as u8,
        get_i("text_dark_b", cfg.text_dark_rgb[2] as i32).clamp(0, 255) as u8,
    ];
    cfg.word_ms = get_i("word_ms", cfg.word_ms as i32).clamp(50, 600) as u64;
    cfg.pixel_ui = map
        .get("pixel_ui")
        .and_then(|v| v.as_bool().ok())
        .unwrap_or(cfg.pixel_ui);
    cfg
}

pub fn make_state_map(
    w: i32,
    h: i32,
    time_s: f64,
    mode: &str,
    camera_on: bool,
    level: f32,
) -> Map {
    let now = Local::now();
    let mut s = Map::new();
    s.insert("w".into(), Dynamic::from_float(w as f64));
    s.insert("h".into(), Dynamic::from_float(h as f64));
    s.insert("time".into(), Dynamic::from_float(time_s));
    s.insert("mode".into(), Dynamic::from(mode.to_string()));
    s.insert("camera_on".into(), Dynamic::from_bool(camera_on));
    s.insert("level".into(), Dynamic::from_float(level as f64));
    s.insert(
        "hour".into(),
        Dynamic::from_int(now.format("%H").to_string().parse::<i64>().unwrap_or(0)),
    );
    s.insert(
        "minute".into(),
        Dynamic::from_int(now.format("%M").to_string().parse::<i64>().unwrap_or(0)),
    );
    s.insert(
        "second".into(),
        Dynamic::from_int(now.format("%S").to_string().parse::<i64>().unwrap_or(0)),
    );
    s.insert(
        "time_str".into(),
        Dynamic::from(now.format("%I:%M %p").to_string().trim_start_matches('0').to_string()),
    );
    s.insert(
        "date_str".into(),
        Dynamic::from(now.format("%a, %b %d").to_string()),
    );
    s
}

impl UiProgram {
    pub fn compile_and_validate(src: &str) -> Result<Self, String> {
        let cmds = Rc::new(RefCell::new(Vec::new()));
        let engine = build_sandboxed_engine(&cmds);
        let ast = engine
            .compile(src)
            .map_err(|e| format!("Rhai syntax error: {e}"))?;
        let mut scope = Scope::new();
        let map = engine
            .call_fn::<Map>(&mut scope, &ast, "ui_config", ())
            .map_err(|e| format!("ui_config() error: {e}"))?;
        let config = parse_config_from_map(&map);
        let has_draw = ast.iter_functions().any(|f| f.name == "ui_draw");

        if has_draw {
            let sample = make_state_map(1920, 1080, 0.5, "idle", false, 0.0);
            let mut draw_scope = Scope::new();
            engine
                .call_fn::<Dynamic>(&mut draw_scope, &ast, "ui_draw", (sample,))
                .map_err(|e| format!("ui_draw() error: {e}"))?;
            cmds.borrow_mut().clear();
        }

        Ok(Self {
            config,
            src: src.to_string(),
            engine,
            ast,
            cmds,
            has_draw,
        })
    }

    pub fn run_draw(&self, state_map: Map) -> Result<Vec<DrawCmd>, String> {
        if !self.has_draw {
            return Ok(Vec::new());
        }
        self.cmds.borrow_mut().clear();
        let mut scope = Scope::new();
        self.engine
            .call_fn::<Dynamic>(&mut scope, &self.ast, "ui_draw", (state_map,))
            .map_err(|e| format!("ui_draw() runtime error: {e}"))?;
        Ok(self.cmds.borrow().clone())
    }
}

fn blend_sdf(
    comp_buf: &mut [u8],
    w: i32,
    h: i32,
    ix0: i32,
    iy0: i32,
    ix1: i32,
    iy1: i32,
    color: [u8; 4],
    glow_px: f32,
    sdf_fn: impl Fn(f32, f32) -> f32,
) {
    let base_a = (color[3] as f32) / 255.0;
    if base_a <= 0.002 {
        return;
    }
    let cr = color[0] as f32;
    let cg = color[1] as f32;
    let cb = color[2] as f32;
    let x0 = ix0.max(0);
    let y0 = iy0.max(0);
    let x1 = ix1.min(w);
    let y1 = iy1.min(h);

    for sy in y0..y1 {
        let py = sy as f32 + 0.5;
        for sx in x0..x1 {
            let px = sx as f32 + 0.5;
            let sdf = sdf_fn(px, py);
            let fill_a = (0.5 - sdf / 1.2).clamp(0.0, 1.0);
            let halo_a = if glow_px > 0.5 && sdf > 0.0 {
                (1.0 - sdf / glow_px).clamp(0.0, 1.0).powf(2.4) * 0.65
            } else {
                0.0
            };
            let a = fill_a.max(halo_a) * base_a;
            if a <= 0.003 {
                continue;
            }
            let di = ((sy * w + sx) as usize) * 4;
            let inv = 1.0 - a;
            comp_buf[di] = (cb * a + comp_buf[di] as f32 * inv).clamp(0.0, 255.0) as u8;
            comp_buf[di + 1] = (cg * a + comp_buf[di + 1] as f32 * inv).clamp(0.0, 255.0) as u8;
            comp_buf[di + 2] = (cr * a + comp_buf[di + 2] as f32 * inv).clamp(0.0, 255.0) as u8;
            comp_buf[di + 3] = (a * 255.0 + comp_buf[di + 3] as f32 * inv).clamp(0.0, 255.0) as u8;
        }
    }
}

fn rotate_pt(px: f32, py: f32, rot: f32) -> (f32, f32) {
    if rot.abs() < 1e-4 {
        return (px, py);
    }
    let (s, c) = rot.sin_cos();
    (px * c + py * s, -px * s + py * c)
}

pub fn render_draw_cmds(comp_buf: &mut [u8], w: i32, h: i32, hdc_scr: HDC, cmds: &[DrawCmd]) {
    for cmd in cmds {
        match cmd {
            DrawCmd::Circle { cx, cy, r, color, glow_px } => {
                let pad = r + glow_px + 2.0;
                blend_sdf(
                    comp_buf,
                    w,
                    h,
                    (cx - pad).floor() as i32,
                    (cy - pad).floor() as i32,
                    (cx + pad).ceil() as i32,
                    (cy + pad).ceil() as i32,
                    *color,
                    *glow_px,
                    |px, py| (px - cx).hypot(py - cy) - r,
                );
            }
            DrawCmd::Ring {
                cx,
                cy,
                r,
                thickness,
                start_deg,
                end_deg,
                color,
                glow_px,
            } => {
                let pad = r + thickness * 0.5 + glow_px + 2.0;
                let half_t = thickness * 0.5;
                let span = (end_deg - start_deg).abs();
                let full_circle = span >= 359.5;
                let s_norm = start_deg.rem_euclid(360.0);
                let e_norm = end_deg.rem_euclid(360.0);
                blend_sdf(
                    comp_buf,
                    w,
                    h,
                    (cx - pad).floor() as i32,
                    (cy - pad).floor() as i32,
                    (cx + pad).ceil() as i32,
                    (cy + pad).ceil() as i32,
                    *color,
                    *glow_px,
                    |px, py| {
                        let dx = px - cx;
                        let dy = py - cy;
                        let radial = (dx.hypot(dy) - r).abs() - half_t;
                        if full_circle {
                            return radial;
                        }
                        let mut ang = dy.atan2(dx).to_degrees() + 90.0;
                        ang = ang.rem_euclid(360.0);
                        let inside = if s_norm <= e_norm {
                            ang >= s_norm && ang <= e_norm
                        } else {
                            ang >= s_norm || ang <= e_norm
                        };
                        if inside { radial } else { 999.0 }
                    },
                );
            }
            DrawCmd::Rect { x, y, w: rw, h: rh, rot, color, glow_px } => {
                let cx = x + rw * 0.5;
                let cy = y + rh * 0.5;
                let pad = rw.hypot(*rh) * 0.5 + glow_px + 2.0;
                let hw = rw * 0.5;
                let hh = rh * 0.5;
                blend_sdf(
                    comp_buf,
                    w,
                    h,
                    (cx - pad).floor() as i32,
                    (cy - pad).floor() as i32,
                    (cx + pad).ceil() as i32,
                    (cy + pad).ceil() as i32,
                    *color,
                    *glow_px,
                    |px, py| {
                        let (rx, ry) = rotate_pt(px - cx, py - cy, *rot);
                        let dx = rx.abs() - hw;
                        let dy = ry.abs() - hh;
                        dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0)
                    },
                );
            }
            DrawCmd::RoundRect { x, y, w: rw, h: rh, radius, color, glow_px } => {
                let cx = x + rw * 0.5;
                let cy = y + rh * 0.5;
                let hw = rw * 0.5;
                let hh = rh * 0.5;
                let rad = radius.min(hw).min(hh);
                let pad = glow_px + 2.0;
                blend_sdf(
                    comp_buf,
                    w,
                    h,
                    (x - pad).floor() as i32,
                    (y - pad).floor() as i32,
                    (x + rw + pad).ceil() as i32,
                    (y + rh + pad).ceil() as i32,
                    *color,
                    *glow_px,
                    |px, py| {
                        let dx = (px - cx).abs() - (hw - rad);
                        let dy = (py - cy).abs() - (hh - rad);
                        dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - rad
                    },
                );
            }
            DrawCmd::Triangle { cx, cy, size, rot, color, glow_px } => {
                let r = size * 0.5;
                let pad = r * 1.3 + glow_px + 2.0;
                blend_sdf(
                    comp_buf,
                    w,
                    h,
                    (cx - pad).floor() as i32,
                    (cy - pad).floor() as i32,
                    (cx + pad).ceil() as i32,
                    (cy + pad).ceil() as i32,
                    *color,
                    *glow_px,
                    |px, py| {
                        let (rx, ry) = rotate_pt(px - cx, py - cy, *rot);
                        let mut qx = rx.abs();
                        let mut qy = -(ry - r * 0.25);
                        let k = 3.0f32.sqrt();
                        qx -= r;
                        qy += r / k;
                        if qx + k * qy > 0.0 {
                            let nx = (qx - k * qy) * 0.5;
                            let ny = (-k * qx - qy) * 0.5;
                            qx = nx;
                            qy = ny;
                        }
                        qx -= qx.clamp(-2.0 * r, 0.0);
                        -qx.hypot(qy) * qy.signum()
                    },
                );
            }
            DrawCmd::Diamond { cx, cy, w: dw, h: dh, rot, color, glow_px } => {
                let hw = (dw * 0.5).max(1.0);
                let hh = (dh * 0.5).max(1.0);
                let pad = hw.hypot(hh) + glow_px + 2.0;
                let norm = (1.0 / (hw * hw) + 1.0 / (hh * hh)).sqrt().max(1e-4);
                blend_sdf(
                    comp_buf,
                    w,
                    h,
                    (cx - pad).floor() as i32,
                    (cy - pad).floor() as i32,
                    (cx + pad).ceil() as i32,
                    (cy + pad).ceil() as i32,
                    *color,
                    *glow_px,
                    |px, py| {
                        let (rx, ry) = rotate_pt(px - cx, py - cy, *rot);
                        (rx.abs() / hw + ry.abs() / hh - 1.0) / norm
                    },
                );
            }
            DrawCmd::Polygon { pts, color, glow_px } => {
                if pts.len() < 3 {
                    continue;
                }
                let mut min_x = f32::MAX;
                let mut min_y = f32::MAX;
                let mut max_x = f32::MIN;
                let mut max_y = f32::MIN;
                for p in pts {
                    min_x = min_x.min(p[0]);
                    min_y = min_y.min(p[1]);
                    max_x = max_x.max(p[0]);
                    max_y = max_y.max(p[1]);
                }
                let pad = glow_px + 2.0;
                blend_sdf(
                    comp_buf,
                    w,
                    h,
                    (min_x - pad).floor() as i32,
                    (min_y - pad).floor() as i32,
                    (max_x + pad).ceil() as i32,
                    (max_y + pad).ceil() as i32,
                    *color,
                    *glow_px,
                    |px, py| {
                        let mut d = (px - pts[0][0]).powi(2) + (py - pts[0][1]).powi(2);
                        let mut s = 1.0f32;
                        let n = pts.len();
                        let mut j = n - 1;
                        for i in 0..n {
                            let ex = pts[j][0] - pts[i][0];
                            let ey = pts[j][1] - pts[i][1];
                            let wx = px - pts[i][0];
                            let wy = py - pts[i][1];
                            let denom = (ex * ex + ey * ey).max(1e-6);
                            let t = ((wx * ex + wy * ey) / denom).clamp(0.0, 1.0);
                            let bx = wx - ex * t;
                            let by = wy - ey * t;
                            d = d.min(bx * bx + by * by);
                            let c0 = py >= pts[i][1];
                            let c1 = py < pts[j][1];
                            let c2 = ex * wy > ey * wx;
                            if (c0 && c1 && c2) || (!c0 && !c1 && !c2) {
                                s = -s;
                            }
                            j = i;
                        }
                        s * d.sqrt()
                    },
                );
            }
            DrawCmd::Line { x1, y1, x2, y2, thickness, color, glow_px } => {
                let half_t = thickness * 0.5;
                let pad = half_t + glow_px + 2.0;
                blend_sdf(
                    comp_buf,
                    w,
                    h,
                    (x1.min(*x2) - pad).floor() as i32,
                    (y1.min(*y2) - pad).floor() as i32,
                    (x1.max(*x2) + pad).ceil() as i32,
                    (y1.max(*y2) + pad).ceil() as i32,
                    *color,
                    *glow_px,
                    |px, py| {
                        let vx = x2 - x1;
                        let vy = y2 - y1;
                        let wx = px - x1;
                        let wy = py - y1;
                        let denom = (vx * vx + vy * vy).max(1e-6);
                        let t = ((wx * vx + wy * vy) / denom).clamp(0.0, 1.0);
                        (wx - vx * t).hypot(wy - vy * t) - half_t
                    },
                );
            }
            DrawCmd::Text { x, y, text, size, color, shadow_px } => {
                draw_gdi_text(comp_buf, w, h, hdc_scr, *x as i32, *y as i32, text, *size, *color, *shadow_px);
            }
        }
    }
}

fn draw_gdi_text(
    comp_buf: &mut [u8],
    w: i32,
    h: i32,
    hdc_scr: HDC,
    ox: i32,
    oy: i32,
    text: &str,
    size: i32,
    color: [u8; 4],
    shadow_px: f32,
) {
    let bw = 640i32;
    let bh = (size * 2).max(40);
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    let face: Vec<u16> = "Segoe UI".encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let hdc = CreateCompatibleDC(hdc_scr);
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: bw,
            biHeight: -bh,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..std::mem::zeroed()
        };
        let mut bits: *mut c_void = null_mut();
        let hbmp: HBITMAP = CreateDIBSection(hdc, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if hbmp.is_null() || bits.is_null() {
            if !hbmp.is_null() {
                DeleteObject(hbmp as HGDIOBJ);
            }
            DeleteDC(hdc);
            return;
        }
        let old_bmp = SelectObject(hdc, hbmp as HGDIOBJ);
        let hfont: HFONT = CreateFontW(
            -size,
            0,
            0,
            0,
            FW_BOLD as i32,
            0,
            0,
            0,
            0,
            0,
            0,
            4,
            0,
            face.as_ptr(),
        );
        let old_font = SelectObject(hdc, hfont as HGDIOBJ);
        SetBkMode(hdc, TRANSPARENT as i32);
        SetTextColor(hdc, 0x00FF_FFFF);
        let mut rc = RECT { left: 0, top: 0, right: bw, bottom: bh };
        DrawTextW(
            hdc,
            wide.as_mut_ptr(),
            wide.len() as i32,
            &mut rc,
            DT_LEFT | DT_TOP | DT_SINGLELINE | DT_NOPREFIX,
        );
        let src = std::slice::from_raw_parts(bits as *const u8, (bw * bh * 4) as usize);
        let base_a = color[3] as f32 / 255.0;
        let sh = shadow_px.round() as i32;

        if sh > 0 {
            for ty in 0..bh {
                let sy = oy + ty + sh;
                if sy < 0 || sy >= h {
                    continue;
                }
                for tx in 0..bw {
                    let sx = ox + tx + sh;
                    if sx < 0 || sx >= w {
                        continue;
                    }
                    let m = src[((ty * bw + tx) as usize) * 4 + 1];
                    if m == 0 {
                        continue;
                    }
                    let sa = (m as f32 / 255.0) * 0.55 * base_a;
                    let di = ((sy * w + sx) as usize) * 4;
                    let inv = 1.0 - sa;
                    comp_buf[di] = (14.0 * sa + comp_buf[di] as f32 * inv).min(255.0) as u8;
                    comp_buf[di + 1] = (12.0 * sa + comp_buf[di + 1] as f32 * inv).min(255.0) as u8;
                    comp_buf[di + 2] = (10.0 * sa + comp_buf[di + 2] as f32 * inv).min(255.0) as u8;
                    comp_buf[di + 3] = (sa * 255.0 + comp_buf[di + 3] as f32 * inv).min(255.0) as u8;
                }
            }
        }

        for ty in 0..bh {
            let sy = oy + ty;
            if sy < 0 || sy >= h {
                continue;
            }
            for tx in 0..bw {
                let sx = ox + tx;
                if sx < 0 || sx >= w {
                    continue;
                }
                let m = src[((ty * bw + tx) as usize) * 4 + 1];
                if m == 0 {
                    continue;
                }
                let ta = (m as f32 / 255.0) * base_a;
                let di = ((sy * w + sx) as usize) * 4;
                let inv = 1.0 - ta;
                comp_buf[di] = (color[2] as f32 * ta + comp_buf[di] as f32 * inv).min(255.0) as u8;
                comp_buf[di + 1] = (color[1] as f32 * ta + comp_buf[di + 1] as f32 * inv).min(255.0) as u8;
                comp_buf[di + 2] = (color[0] as f32 * ta + comp_buf[di + 2] as f32 * inv).min(255.0) as u8;
                comp_buf[di + 3] = (ta * 255.0 + comp_buf[di + 3] as f32 * inv).min(255.0) as u8;
            }
        }

        SelectObject(hdc, old_font);
        DeleteObject(hfont as HGDIOBJ);
        SelectObject(hdc, old_bmp);
        DeleteObject(hbmp as HGDIOBJ);
        DeleteDC(hdc);
    }
}
