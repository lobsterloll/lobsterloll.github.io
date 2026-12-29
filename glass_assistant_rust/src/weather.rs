use chrono::Timelike;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WeatherKind {
    None,
    Rain,
    Snow,
    Fog,
    Sunny,
    ClearNight,
    Cloudy,
    PartlyCloudy,
}

struct WeatherDrop {
    x: f32,
    y: f32,
    vx: f32,
    vy: f32,
    len: f32,
    alpha: f32,
    phase: f32,
}

pub struct WeatherState {
    pub enabled: bool,
    pub intensity: f32,
    pub kind: WeatherKind,
    pub condition_label: String,
    drops: Vec<WeatherDrop>,
    last_fetch: Option<Instant>,
}

impl WeatherState {
    fn hash01(mut n: u32) -> f32 {
        n ^= n << 13;
        n ^= n >> 17;
        n ^= n << 5;
        (n & 0x00FF_FFFF) as f32 / 16_777_215.0
    }

    pub fn new(w: i32, h: i32) -> Self {
        let mut drops = Vec::with_capacity(140);
        for i in 0..140u32 {
            let r1 = Self::hash01(i * 17 + 3);
            let r2 = Self::hash01(i * 31 + 7);
            let r3 = Self::hash01(i * 53 + 11);
            drops.push(WeatherDrop {
                x: r1 * w.max(640) as f32,
                y: r2 * h.max(480) as f32,
                vx: -48.0 - r3 * 34.0,
                vy: 460.0 + r2 * 260.0,
                len: 14.0 + r3 * 18.0,
                alpha: 0.28 + r1 * 0.20,
                phase: r3 * std::f32::consts::TAU,
            });
        }
        Self {
            enabled: true,
            intensity: 1.0,
            kind: WeatherKind::None,
            condition_label: String::new(),
            drops,
            last_fetch: None,
        }
    }

    pub fn is_night_now() -> bool {
        let hr = chrono::Local::now().hour();
        hr < 6 || hr >= 19
    }

    pub fn classify_condition(cond: &str) -> WeatherKind {
        let low = cond.to_lowercase();
        if low.contains("rain")
            || low.contains("drizzle")
            || low.contains("shower")
            || low.contains("thunder")
        {
            WeatherKind::Rain
        } else if low.contains("snow") || low.contains("sleet") || low.contains("blizzard") {
            WeatherKind::Snow
        } else if low.contains("fog") || low.contains("mist") || low.contains("haze") {
            WeatherKind::Fog
        } else if low.contains("partly") || low.contains("scattered") || low.contains("mostly sunny") {
            WeatherKind::PartlyCloudy
        } else if low.contains("cloud") || low.contains("overcast") {
            WeatherKind::Cloudy
        } else if low.contains("night") {
            WeatherKind::ClearNight
        } else if low.contains("sunny") || low.contains("clear") {
            if Self::is_night_now() {
                WeatherKind::ClearNight
            } else {
                WeatherKind::Sunny
            }
        } else {
            WeatherKind::PartlyCloudy
        }
    }

    pub fn parse_override(name: &str) -> Option<WeatherKind> {
        match name.trim().to_lowercase().as_str() {
            "sunny" | "clear" => Some(WeatherKind::Sunny),
            "night" | "clear_night" | "clear night" => Some(WeatherKind::ClearNight),
            "cloudy" | "overcast" => Some(WeatherKind::Cloudy),
            "partly_cloudy" | "partly cloudy" => Some(WeatherKind::PartlyCloudy),
            "rain" => Some(WeatherKind::Rain),
            "snow" => Some(WeatherKind::Snow),
            "fog" => Some(WeatherKind::Fog),
            _ => None,
        }
    }

    fn classify_wmo(code: i64) -> (WeatherKind, &'static str) {
        match code {
            0 | 1 => {
                if Self::is_night_now() {
                    (WeatherKind::ClearNight, "Clear Night")
                } else {
                    (WeatherKind::Sunny, "Clear / Sunny")
                }
            }
            2 => (WeatherKind::PartlyCloudy, "Partly Cloudy"),
            3 => (WeatherKind::Cloudy, "Cloudy"),
            45 | 48 => (WeatherKind::Fog, "Fog"),
            51..=67 | 80..=82 | 95..=99 => (WeatherKind::Rain, "Rain"),
            71..=77 | 85 | 86 => (WeatherKind::Snow, "Snow"),
            _ => (WeatherKind::PartlyCloudy, "Partly Cloudy"),
        }
    }

    pub fn load_cached(base: Option<&Path>) -> Option<(WeatherKind, String)> {
        let dir = base?;
        let raw = fs::read_to_string(dir.join("weather_cache.txt")).ok()?;
        let line = raw.trim();
        if line.is_empty() {
            return None;
        }
        Some((Self::classify_condition(line), line.to_string()))
    }

    fn save_cached(base: Option<&Path>, label: &str) {
        if let Some(dir) = base {
            let _ = fs::create_dir_all(dir);
            let _ = fs::write(dir.join("weather_cache.txt"), label);
        }
    }

    pub fn maybe_spawn_refresh(
        shared_cond: &Arc<Mutex<(WeatherKind, String)>>,
        last_fetch: &mut Option<Instant>,
        cache_dir: Option<std::path::PathBuf>,
    ) {
        let should = last_fetch
            .map(|t| t.elapsed() >= Duration::from_secs(900))
            .unwrap_or(true);
        if !should {
            return;
        }
        *last_fetch = Some(Instant::now());
        let sc = Arc::clone(shared_cond);
        thread::spawn(move || {
            let agent = ureq::AgentBuilder::new()
                .timeout_connect(Duration::from_secs(3))
                .timeout_read(Duration::from_secs(3))
                .timeout(Duration::from_secs(4))
                .build();

            if let Ok(resp) = agent
                .get("https://wttr.in/?format=%C")
                .set("User-Agent", "curl/8.0")
                .call()
            {
                if let Ok(txt) = resp.into_string() {
                    let clean = txt.trim().to_string();
                    if !clean.is_empty() && !clean.contains('<') && clean.len() < 60 {
                        let k = Self::classify_condition(&clean);
                        Self::save_cached(cache_dir.as_deref(), &clean);
                        let mut g = sc.lock().unwrap();
                        *g = (k, clean);
                        return;
                    }
                }
            }

            if let Ok(geo_resp) = agent.get("http://ip-api.com/json/?fields=lat,lon").call() {
                if let Ok(geo_str) = geo_resp.into_string() {
                    if let Ok(gv) = serde_json::from_str::<serde_json::Value>(&geo_str) {
                        if let (Some(lat), Some(lon)) = (
                            gv.get("lat").and_then(|v| v.as_f64()),
                            gv.get("lon").and_then(|v| v.as_f64()),
                        ) {
                            let url = format!(
                                "https://api.open-meteo.com/v1/forecast?latitude={lat:.3}&longitude={lon:.3}&current=weather_code"
                            );
                            if let Ok(m_resp) = agent.get(&url).call() {
                                if let Ok(m_str) = m_resp.into_string() {
                                    if let Ok(mv) = serde_json::from_str::<serde_json::Value>(&m_str) {
                                        if let Some(code) = mv
                                            .get("current")
                                            .and_then(|c| c.get("weather_code"))
                                            .and_then(|v| v.as_i64())
                                        {
                                            let (k, lbl) = Self::classify_wmo(code);
                                            Self::save_cached(cache_dir.as_deref(), lbl);
                                            let mut g = sc.lock().unwrap();
                                            *g = (k, lbl.to_string());
                                            return;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            let mut g = sc.lock().unwrap();
            if g.0 == WeatherKind::None {
                if let Some((ck, cl)) = Self::load_cached(cache_dir.as_deref()) {
                    *g = (ck, cl);
                } else {
                    *g = (WeatherKind::PartlyCloudy, "Unknown (offline fallback)".to_string());
                }
            }
        });
    }

    pub fn step(&mut self, dt: f32, w: i32, h: i32, time_s: f32) {
        if !self.enabled || self.kind == WeatherKind::None {
            return;
        }
        let wf = w.max(640) as f32;
        let hf = h.max(480) as f32;
        for d in &mut self.drops {
            match self.kind {
                WeatherKind::Rain => {
                    d.x += d.vx * dt;
                    d.y += d.vy * dt;
                }
                WeatherKind::Snow => {
                    d.x += ((time_s * 1.4 + d.phase).sin() * 32.0) * dt;
                    d.y += (d.vy * 0.18) * dt;
                }
                WeatherKind::Fog | WeatherKind::Cloudy | WeatherKind::PartlyCloudy => {
                    d.x += (16.0 + d.phase * 2.5) * dt;
                    d.y += ((time_s * 0.5 + d.phase).sin() * 4.5) * dt;
                }
                WeatherKind::Sunny | WeatherKind::ClearNight => {
                    d.x += ((time_s * 0.6 + d.phase).cos() * 12.0) * dt;
                    d.y -= (16.0 + (d.phase * 2.0)) * dt;
                }
                WeatherKind::None => {}
            }
            if d.y > hf + 20.0 {
                d.y = -15.0;
                d.x = (d.x + 137.0) % wf;
            } else if d.y < -20.0 {
                d.y = hf + 15.0;
                d.x = (d.x + 97.0) % wf;
            }
            if d.x < -20.0 {
                d.x += wf + 20.0;
            } else if d.x > wf + 20.0 {
                d.x -= wf + 20.0;
            }
        }
    }

    #[inline]
    fn blend_px(dst: &mut [u8], w: i32, h: i32, px: i32, py: i32, sr: f32, sg: f32, sb: f32, pa: f32) {
        if px < 0 || px >= w || py < 0 || py >= h || pa <= 0.002 {
            return;
        }
        let idx = ((py * w + px) as usize) * 4;
        let inv = 1.0 - pa;
        dst[idx] = (sb * pa + dst[idx] as f32 * inv).min(255.0) as u8;
        dst[idx + 1] = (sg * pa + dst[idx + 1] as f32 * inv).min(255.0) as u8;
        dst[idx + 2] = (sr * pa + dst[idx + 2] as f32 * inv).min(255.0) as u8;
        dst[idx + 3] = (pa * 255.0 + dst[idx + 3] as f32 * inv).min(255.0) as u8;
    }

    fn render_sky_wash(
        dst: &mut [u8],
        w: i32,
        h: i32,
        top_rgb: [f32; 3],
        bot_rgb: [f32; 3],
        max_alpha: f32,
    ) {
        let hf = h.max(1) as f32;
        for py in (0..h).step_by(2) {
            let t = py as f32 / hf;
            let pa = ((1.0 - t * 0.72) * max_alpha).clamp(0.0, 0.35);
            let sr = top_rgb[0] * (1.0 - t) + bot_rgb[0] * t;
            let sg = top_rgb[1] * (1.0 - t) + bot_rgb[1] * t;
            let sb = top_rgb[2] * (1.0 - t) + bot_rgb[2] * t;
            let inv = 1.0 - pa;
            let add_b = sb * pa;
            let add_g = sg * pa;
            let add_r = sr * pa;
            let add_a = pa * 255.0;
            for px in (0..w).step_by(2) {
                let idx = ((py * w + px) as usize) * 4;
                dst[idx] = (add_b + dst[idx] as f32 * inv).min(255.0) as u8;
                dst[idx + 1] = (add_g + dst[idx + 1] as f32 * inv).min(255.0) as u8;
                dst[idx + 2] = (add_r + dst[idx + 2] as f32 * inv).min(255.0) as u8;
                dst[idx + 3] = (add_a + dst[idx + 3] as f32 * inv).min(255.0) as u8;
            }
        }
    }

    fn render_sun(&self, dst: &mut [u8], w: i32, h: i32, time_s: f32, mult: f32) {
        Self::render_sky_wash(
            dst,
            w,
            h,
            [68.0, 148.0, 232.0],
            [245.0, 198.0, 118.0],
            (0.18 * mult).min(0.32),
        );
        let rad = 380.0f32;
        let cx = w as f32 - 64.0;
        let cy = 54.0f32;
        let pulse = 0.90 + 0.10 * (time_s * 0.8).sin();
        let x0 = (w - rad as i32 - 64).max(0);
        let y1 = (rad as i32 + 54).min(h);
        for py in 0..y1 {
            let dy = py as f32 - cy;
            for px in x0..w {
                let dx = px as f32 - cx;
                let dist = (dx * dx + dy * dy).sqrt();
                if dist >= rad {
                    continue;
                }
                let t = 1.0 - dist / rad;
                let core = if dist < 44.0 { (1.0 - dist / 44.0) * 0.45 } else { 0.0 };
                let ang = dy.atan2(dx);
                let ray = 0.68 + 0.32 * (ang * 8.0 + time_s * 0.35).sin().abs();
                let pa = ((t * t * 0.28 * ray * pulse + core) * mult).clamp(0.0, 0.55);
                Self::blend_px(dst, w, h, px, py, 255.0, 224.0, 138.0, pa);
            }
        }
        for d in self.drops.iter().take(40) {
            let cx = d.x.round() as i32;
            let cy = d.y.round() as i32;
            let shimmer = 0.55 + 0.45 * (time_s * 1.9 + d.phase).sin();
            let pa = (d.alpha * 0.85 * shimmer * mult).min(0.50);
            for dy in -1..=1 {
                for dx in -1..=1 {
                    let k = if dx == 0 && dy == 0 { 1.0 } else { 0.48 };
                    Self::blend_px(dst, w, h, cx + dx, cy + dy, 255.0, 232.0, 160.0, pa * k);
                }
            }
        }
    }

    fn render_clear_night(&self, dst: &mut [u8], w: i32, h: i32, time_s: f32, mult: f32) {
        Self::render_sky_wash(
            dst,
            w,
            h,
            [14.0, 22.0, 54.0],
            [26.0, 38.0, 74.0],
            (0.24 * mult).min(0.35),
        );
        // Glowing moon top-right
        let cx = w as f32 - 86.0;
        let cy = 72.0f32;
        let halo = 180.0f32;
        for py in 0..(cy + halo) as i32 {
            let dy = py as f32 - cy;
            for px in (cx - halo).max(0.0) as i32..w {
                let dx = px as f32 - cx;
                let dist = (dx * dx + dy * dy).sqrt();
                if dist >= halo {
                    continue;
                }
                let core = if dist < 26.0 { (1.0 - dist / 26.0).sqrt() * 0.52 } else { 0.0 };
                let glow = (1.0 - dist / halo).powi(2) * 0.22;
                let pa = ((core + glow) * mult).clamp(0.0, 0.55);
                Self::blend_px(dst, w, h, px, py, 224.0, 234.0, 255.0, pa);
            }
        }
        // Twinkling stars
        for (i, d) in self.drops.iter().take(55).enumerate() {
            let sx = d.x.round() as i32;
            let sy = ((d.y * 0.65) % (h as f32 * 0.7)).round() as i32;
            let tw = 0.35 + 0.65 * (time_s * 2.2 + i as f32 * 0.7).sin().abs();
            let pa = (0.38 * tw * mult).min(0.60);
            Self::blend_px(dst, w, h, sx, sy, 238.0, 244.0, 255.0, pa);
            Self::blend_px(dst, w, h, sx + 1, sy, 220.0, 232.0, 255.0, pa * 0.45);
        }
    }

    fn render_clouds(&self, dst: &mut [u8], w: i32, h: i32, time_s: f32, mult: f32, with_wash: bool) {
        if with_wash {
            Self::render_sky_wash(
                dst,
                w,
                h,
                [88.0, 102.0, 124.0],
                [130.0, 142.0, 160.0],
                (0.16 * mult).min(0.28),
            );
        }
        let puffs = [
            (0.14, 0.13, 250.0, 74.0, 14.0, 1.0),
            (0.26, 0.16, 190.0, 58.0, 14.0, 0.85),
            (0.48, 0.10, 280.0, 82.0, 11.0, 1.0),
            (0.60, 0.14, 210.0, 62.0, 11.0, 0.85),
            (0.82, 0.17, 240.0, 70.0, 17.0, 1.0),
            (0.36, 0.25, 220.0, 64.0, 9.0, 0.75),
        ];
        let wf = w as f32;
        let hf = h as f32;
        for (i, &(bx, by, rx, ry, spd, layer_k)) in puffs.iter().enumerate() {
            let cx = ((bx * wf + time_s * spd + (i as f32) * 32.0) % (wf + rx * 2.0)) - rx;
            let cy = by * hf;
            let x0 = (cx - rx).floor().max(0.0) as i32;
            let x1 = (cx + rx).ceil().min((w - 1) as f32) as i32;
            let y0 = (cy - ry).floor().max(0.0) as i32;
            let y1 = (cy + ry).ceil().min((h - 1) as f32) as i32;
            for py in (y0..=y1).step_by(2) {
                let ny = (py as f32 - cy) / ry;
                let shade = ((ny + 1.0) * 0.5).clamp(0.0, 1.0);
                let sr = 236.0 - shade * 46.0;
                let sg = 240.0 - shade * 44.0;
                let sb = 246.0 - shade * 38.0;
                for px in (x0..=x1).step_by(2) {
                    let nx = (px as f32 - cx) / rx;
                    let d2 = nx * nx + ny * ny;
                    if d2 >= 1.0 {
                        continue;
                    }
                    let falloff = (1.0 - d2).powi(2);
                    let pa = (falloff * 0.24 * layer_k * mult).clamp(0.0, 0.42);
                    Self::blend_px(dst, w, h, px, py, sr, sg, sb, pa);
                }
            }
        }
    }

    pub fn render(&self, dst: &mut [u8], w: i32, h: i32, time_s: f32) {
        self.render_with_alpha(dst, w, h, time_s, 1.0);
    }

    pub fn render_with_alpha(&self, dst: &mut [u8], w: i32, h: i32, time_s: f32, fade_alpha: f32) {
        if !self.enabled || self.kind == WeatherKind::None || fade_alpha <= 0.01 {
            return;
        }
        let mult = self.intensity.clamp(0.35, 2.0) * fade_alpha.clamp(0.0, 1.0);
        match self.kind {
            WeatherKind::Rain => {
                Self::render_sky_wash(
                    dst,
                    w,
                    h,
                    [42.0, 60.0, 88.0],
                    [68.0, 86.0, 114.0],
                    (0.16 * mult).min(0.28),
                );
                for (i, d) in self.drops.iter().enumerate() {
                    let steps = d.len as i32;
                    for s in 0..steps {
                        let px = (d.x + (s as f32) * -0.12).round() as i32;
                        let py = (d.y + s as f32).round() as i32;
                        let pa = (d.alpha * (1.0 - (s as f32 / d.len) * 0.30) * mult).min(0.65);
                        Self::blend_px(dst, w, h, px, py, 200.0, 226.0, 252.0, pa);
                        Self::blend_px(dst, w, h, px + 1, py, 180.0, 214.0, 248.0, pa * 0.55);
                    }
                    if i % 5 == 0 && d.y > (h - 60) as f32 {
                        let sx = d.x.round() as i32;
                        let sy = (h - 6).max(0);
                        Self::blend_px(dst, w, h, sx - 2, sy, 215.0, 236.0, 255.0, 0.35 * mult);
                        Self::blend_px(dst, w, h, sx + 2, sy, 215.0, 236.0, 255.0, 0.35 * mult);
                    }
                }
            }
            WeatherKind::Snow => {
                Self::render_sky_wash(
                    dst,
                    w,
                    h,
                    [78.0, 98.0, 126.0],
                    [118.0, 136.0, 162.0],
                    (0.14 * mult).min(0.26),
                );
                for (i, d) in self.drops.iter().take(105).enumerate() {
                    let cx = d.x.round() as i32;
                    let cy = d.y.round() as i32;
                    let r = if i % 4 == 0 { 2 } else { 1 };
                    for dy in -r..=r {
                        for dx in -r..=r {
                            let dist2 = dx * dx + dy * dy;
                            if dist2 > r * r + 1 {
                                continue;
                            }
                            let k = if dist2 == 0 { 1.4 } else { 0.65 };
                            let pa = (d.alpha * k * mult).min(0.75);
                            Self::blend_px(dst, w, h, cx + dx, cy + dy, 246.0, 250.0, 255.0, pa);
                        }
                    }
                }
            }
            WeatherKind::Fog => {
                Self::render_sky_wash(
                    dst,
                    w,
                    h,
                    [170.0, 178.0, 188.0],
                    [198.0, 204.0, 212.0],
                    (0.18 * mult).min(0.30),
                );
                let band_h = (h / 3).max(110);
                for py in (0..band_h).step_by(2) {
                    let t = 1.0 - (py as f32 / band_h as f32);
                    let wave = 0.80 + 0.20 * (time_s * 0.45 + py as f32 * 0.03).sin();
                    let pa = (t * t * 0.22 * wave * mult).min(0.38);
                    for px in (0..w).step_by(2) {
                        Self::blend_px(dst, w, h, px, py, 224.0, 230.0, 236.0, pa);
                    }
                }
            }
            WeatherKind::Sunny => self.render_sun(dst, w, h, time_s, mult),
            WeatherKind::ClearNight => self.render_clear_night(dst, w, h, time_s, mult),
            WeatherKind::Cloudy => self.render_clouds(dst, w, h, time_s, mult, true),
            WeatherKind::PartlyCloudy => {
                self.render_sun(dst, w, h, time_s, mult * 0.78);
                self.render_clouds(dst, w, h, time_s, mult * 0.72, false);
            }
            WeatherKind::None => {}
        }
    }
}
