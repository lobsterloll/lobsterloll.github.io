use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::RgbImage;
use nokhwa::pixel_format::RgbFormat;
use nokhwa::utils::{ApiBackend, CameraIndex, RequestedFormat, RequestedFormatType};
use nokhwa::Camera;
use serde::Deserialize;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

const TRACK_W: usize = 160;
const TRACK_H: usize = 120;

#[derive(Clone)]
struct HighlightItem {
    color: [u8; 3],
    box_norm: [f32; 4],
    tpl_luma: Vec<u8>,
    tpl_w: usize,
    tpl_h: usize,
}

#[derive(Deserialize)]
struct HighlightSpec {
    #[serde(default)]
    label: String,
    box_1000: Vec<f32>,
    #[serde(default)]
    color_rgb: Vec<u8>,
}

struct CameraInner {
    active: bool,
    keep_camera_on: bool,
    latest_frame: Option<RgbImage>,
    point_xy: (i32, i32),
    highlights: Vec<HighlightItem>,
    generation: u64,
}

pub struct CameraManager {
    inner: Arc<Mutex<CameraInner>>,
}

impl CameraManager {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(CameraInner {
                active: false,
                keep_camera_on: false,
                latest_frame: None,
                point_xy: (-1, -1),
                highlights: Vec::new(),
                generation: 0,
            })),
        }
    }

    pub fn is_active(&self) -> bool {
        self.inner.lock().unwrap().active
    }

    pub fn keep_camera_on(&self) -> bool {
        self.inner.lock().unwrap().keep_camera_on
    }

    pub fn set_keep_camera_on(&self, keep: bool) {
        self.inner.lock().unwrap().keep_camera_on = keep;
    }

    pub fn set_point_marker(&self, x_1000: i32, y_1000: i32) {
        let mut g = self.inner.lock().unwrap();
        if !g.active || !(0..=1000).contains(&x_1000) || !(0..=1000).contains(&y_1000) {
            g.point_xy = (-1, -1);
        } else {
            g.point_xy = (x_1000, y_1000);
        }
    }

    pub fn point_marker(&self) -> (i32, i32) {
        let g = self.inner.lock().unwrap();
        if g.active {
            g.point_xy
        } else {
            (-1, -1)
        }
    }

    pub fn clear_highlights(&self) {
        self.inner.lock().unwrap().highlights.clear();
    }

    pub fn add_highlight_json(&self, json_str: &str) {
        let trimmed = json_str.trim();
        if trimmed.is_empty() {
            return;
        }
        let Ok(spec) = serde_json::from_str::<HighlightSpec>(trimmed) else {
            return;
        };
        if spec.box_1000.len() != 4 {
            return;
        }
        let x0 = (spec.box_1000[0] / 1000.0).clamp(0.0, 1.0);
        let y0 = (spec.box_1000[1] / 1000.0).clamp(0.0, 1.0);
        let x1 = (spec.box_1000[2] / 1000.0).clamp(0.0, 1.0);
        let y1 = (spec.box_1000[3] / 1000.0).clamp(0.0, 1.0);
        if x1 <= x0 + 0.02 || y1 <= y0 + 0.02 {
            return;
        }
        let color = if spec.color_rgb.len() >= 3 {
            [spec.color_rgb[0], spec.color_rgb[1], spec.color_rgb[2]]
        } else {
            [255, 80, 80]
        };
        let _ = spec.label;

        let mut g = self.inner.lock().unwrap();
        let (tpl_luma, tpl_w, tpl_h) = if let Some(frame) = g.latest_frame.as_ref() {
            let luma = frame_to_track_luma(frame);
            let tx0 = ((x0 * TRACK_W as f32).round() as usize).min(TRACK_W - 8);
            let ty0 = ((y0 * TRACK_H as f32).round() as usize).min(TRACK_H - 8);
            let tx1 = ((x1 * TRACK_W as f32).round() as usize).clamp(tx0 + 6, TRACK_W);
            let ty1 = ((y1 * TRACK_H as f32).round() as usize).clamp(ty0 + 6, TRACK_H);
            let tw = tx1 - tx0;
            let th = ty1 - ty0;
            let mut tpl = Vec::with_capacity(tw * th);
            for y in ty0..ty1 {
                tpl.extend_from_slice(&luma[y * TRACK_W + tx0..y * TRACK_W + tx1]);
            }
            (tpl, tw, th)
        } else {
            (Vec::new(), 0, 0)
        };

        g.highlights.push(HighlightItem {
            color,
            box_norm: [x0, y0, x1, y1],
            tpl_luma,
            tpl_w,
            tpl_h,
        });
    }

    pub fn track_and_get_highlights(&self, frame: &RgbImage) -> Vec<([f32; 4], [u8; 3])> {
        let mut g = self.inner.lock().unwrap();
        if g.highlights.is_empty() {
            return Vec::new();
        }
        let fw = frame.width() as f32;
        let fh = frame.height() as f32;
        let side = fw.min(fh).max(1.0);
        let sx0 = (fw - side) * 0.5;
        let sy0 = (fh - side) * 0.5;
        let luma = frame_to_track_luma(frame);

        let mut out = Vec::with_capacity(g.highlights.len());
        for hl in &mut g.highlights {
            let [mut bx0, mut by0, mut bx1, mut by1] = hl.box_norm;
            if !hl.tpl_luma.is_empty() && hl.tpl_w >= 6 && hl.tpl_h >= 6 {
                let cx = ((bx0 + bx1) * 0.5 * TRACK_W as f32) as isize;
                let cy = ((by0 + by1) * 0.5 * TRACK_H as f32) as isize;
                let rx0 = (cx - (TRACK_W as isize * 35 / 100)).max(0) as usize;
                let ry0 = (cy - (TRACK_H as isize * 35 / 100)).max(0) as usize;
                let rx1 = (cx + (TRACK_W as isize * 35 / 100)).min(TRACK_W as isize) as usize;
                let ry1 = (cy + (TRACK_H as isize * 35 / 100)).min(TRACK_H as isize) as usize;

                if rx1 >= rx0 + hl.tpl_w && ry1 >= ry0 + hl.tpl_h {
                    if let Some((best_x, best_y)) =
                        match_template_sad(&luma, rx0, ry0, rx1, ry1, &hl.tpl_luma, hl.tpl_w, hl.tpl_h)
                    {
                        let nx0 = best_x as f32 / TRACK_W as f32;
                        let ny0 = best_y as f32 / TRACK_H as f32;
                        let nx1 = nx0 + hl.tpl_w as f32 / TRACK_W as f32;
                        let ny1 = ny0 + hl.tpl_h as f32 / TRACK_H as f32;
                        bx0 = 0.65 * nx0 + 0.35 * bx0;
                        by0 = 0.65 * ny0 + 0.35 * by0;
                        bx1 = 0.65 * nx1 + 0.35 * bx1;
                        by1 = 0.65 * ny1 + 0.35 * by1;
                        hl.box_norm = [bx0, by0, bx1, by1];
                    }
                }
            }

            let sq_x0 = ((bx0 * fw - sx0) / side).clamp(0.0, 1.0);
            let sq_y0 = ((by0 * fh - sy0) / side).clamp(0.0, 1.0);
            let sq_x1 = ((bx1 * fw - sx0) / side).clamp(0.0, 1.0);
            let sq_y1 = ((by1 * fh - sy0) / side).clamp(0.0, 1.0);
            if sq_x1 > sq_x0 + 0.02 && sq_y1 > sq_y0 + 0.02 {
                out.push(([sq_x0, sq_y0, sq_x1, sq_y1], hl.color));
            }
        }
        out
    }

    pub fn start(&self) -> bool {
        {
            let g = self.inner.lock().unwrap();
            if g.active {
                return true;
            }
        }

        let generation = {
            let mut g = self.inner.lock().unwrap();
            g.generation += 1;
            g.active = true;
            g.generation
        };

        let (tx, rx) = std::sync::mpsc::sync_channel::<bool>(1);
        let inner = Arc::clone(&self.inner);
        thread::spawn(move || {
            let Some(mut camera) = open_preferred_camera() else {
                let mut g = inner.lock().unwrap();
                if g.generation == generation {
                    g.active = false;
                }
                let _ = tx.send(false);
                return;
            };
            if camera.open_stream().is_err() {
                let mut g = inner.lock().unwrap();
                if g.generation == generation {
                    g.active = false;
                }
                let _ = tx.send(false);
                return;
            }
            if let Some(first_frame) = grab_rgb_frame(&mut camera) {
                let mut g = inner.lock().unwrap();
                if g.active && g.generation == generation {
                    g.latest_frame = Some(first_frame);
                }
            }
            let _ = tx.send(true);

            loop {
                {
                    let g = inner.lock().unwrap();
                    if !g.active || g.generation != generation {
                        break;
                    }
                }
                if let Some(frame) = grab_rgb_frame(&mut camera) {
                    let mut g = inner.lock().unwrap();
                    if g.active && g.generation == generation {
                        g.latest_frame = Some(frame);
                    }
                }
                thread::sleep(Duration::from_millis(33));
            }
            let _ = camera.stop_stream();
        });

        rx.recv_timeout(Duration::from_secs(5)).unwrap_or(false)
    }

    pub fn stop(&self) {
        let mut g = self.inner.lock().unwrap();
        g.active = false;
        g.keep_camera_on = false;
        g.point_xy = (-1, -1);
        g.highlights.clear();
        g.latest_frame = None;
        g.generation += 1;
    }

    pub fn latest_frame(&self) -> Option<RgbImage> {
        let g = self.inner.lock().unwrap();
        if !g.active {
            return None;
        }
        g.latest_frame.clone()
    }

    pub fn capture_jpeg(&self, dest: &Path) -> bool {
        let frame = match self.latest_frame() {
            Some(f) => f,
            None => return false,
        };
        let max_w = 1024u32;
        let resized = if frame.width() > max_w {
            let new_h = ((frame.height() as u64) * (max_w as u64) / (frame.width() as u64)).max(1) as u32;
            image::imageops::resize(&frame, max_w, new_h, FilterType::Triangle)
        } else {
            frame
        };
        let Ok(mut f) = fs::File::create(dest) else {
            return false;
        };
        let mut enc = JpegEncoder::new_with_quality(&mut f, 85);
        enc.encode_image(&resized).is_ok()
    }
}

fn open_preferred_camera() -> Option<Camera> {
    let index = nokhwa::query(ApiBackend::Auto)
        .ok()
        .and_then(|devs| {
            devs.into_iter()
                .find(|d| d.human_name().to_lowercase().contains("hp true vision"))
                .map(|d| d.index().clone())
        })
        .unwrap_or(CameraIndex::Index(0));

    let requested =
        RequestedFormat::new::<RgbFormat>(RequestedFormatType::AbsoluteHighestResolution);
    if let Ok(cam) = Camera::new(index.clone(), requested) {
        return Some(cam);
    }
    let fallback = RequestedFormat::new::<RgbFormat>(RequestedFormatType::None);
    Camera::new(index, fallback).ok()
}

fn grab_rgb_frame(cam: &mut Camera) -> Option<RgbImage> {
    let buf = cam.frame().ok()?;
    let decoded = buf.decode_image::<RgbFormat>().ok()?;
    let w = decoded.width();
    let h = decoded.height();
    RgbImage::from_raw(w, h, decoded.into_raw())
}

fn frame_to_track_luma(frame: &RgbImage) -> Vec<u8> {
    let small = image::imageops::resize(frame, TRACK_W as u32, TRACK_H as u32, FilterType::Triangle);
    small
        .pixels()
        .map(|p| ((p[0] as u16 * 77 + p[1] as u16 * 150 + p[2] as u16 * 29) >> 8) as u8)
        .collect()
}

fn match_template_sad(
    luma: &[u8],
    rx0: usize,
    ry0: usize,
    rx1: usize,
    ry1: usize,
    tpl: &[u8],
    tw: usize,
    th: usize,
) -> Option<(usize, usize)> {
    let mut best_sad = u64::MAX;
    let mut best_xy = (rx0, ry0);
    let step = 2usize;
    for y in (ry0..=ry1 - th).step_by(step) {
        for x in (rx0..=rx1 - tw).step_by(step) {
            let mut sad = 0u64;
            for ty in (0..th).step_by(2) {
                let row_l = &luma[(y + ty) * TRACK_W + x..];
                let row_t = &tpl[ty * tw..];
                for tx in (0..tw).step_by(2) {
                    sad += row_l[tx].abs_diff(row_t[tx]) as u64;
                }
            }
            if sad < best_sad {
                best_sad = sad;
                best_xy = (x, y);
            }
        }
    }
    let avg_diff = best_sad as f32 / (((tw + 1) / 2) * ((th + 1) / 2)).max(1) as f32;
    if avg_diff <= 28.0 {
        Some(best_xy)
    } else {
        None
    }
}
