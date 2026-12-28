import ctypes
import ctypes.wintypes as wintypes
import math
import tkinter as tk

import numpy as np
from PIL import Image


DEFAULT_SETTINGS: dict = {
    "camera_shape": "circle",  # circle | triangle | square | rectangle
    "camera_size": 180,
    "camera_offset_x": 22,
    "camera_offset_y": 92,
    "glow_enabled": True,
    "glow_reach_ratio": 0.065,
    "glow_color_rgb": [255, 188, 42],
    "orb_size": 22,
    "orb_color_rgb": [255, 188, 42],
    "toast_x": 70,
    "toast_y": 110,
    "toast_font": "Segoe UI",
    "toast_size": 11,
    "toast_color_rgb": [],
    "anim_speed": 1.0,
    "post_speech_fade_ms": 2500,
}


def clamp_rgb(val, default: list[int]) -> list[int]:
    if isinstance(val, (list, tuple)) and len(val) == 3:
        try:
            return [max(0, min(255, int(c))) for c in val]
        except (TypeError, ValueError):
            pass
    return list(default)


def clamp_settings(raw: dict) -> dict:
    s = dict(DEFAULT_SETTINGS)
    if isinstance(raw, dict):
        s.update(raw)
    shape = str(s.get("camera_shape") or "circle").strip().lower()
    s["camera_shape"] = shape if shape in ("circle", "triangle", "square", "rectangle") else "circle"
    for key, lo, hi in (
        ("camera_size", 100, 360),
        ("camera_offset_x", 0, 1600),
        ("camera_offset_y", 0, 900),
        ("orb_size", 8, 60),
        ("toast_x", 10, 1600),
        ("toast_y", 10, 900),
        ("toast_size", 8, 28),
        ("post_speech_fade_ms", 500, 8000),
    ):
        try:
            s[key] = max(lo, min(hi, int(s[key])))
        except (TypeError, ValueError):
            s[key] = DEFAULT_SETTINGS[key]
    try:
        s["glow_reach_ratio"] = max(0.03, min(0.18, float(s["glow_reach_ratio"])))
    except (TypeError, ValueError):
        s["glow_reach_ratio"] = DEFAULT_SETTINGS["glow_reach_ratio"]
    try:
        s["anim_speed"] = max(0.4, min(2.5, float(s["anim_speed"])))
    except (TypeError, ValueError):
        s["anim_speed"] = DEFAULT_SETTINGS["anim_speed"]
    s["glow_enabled"] = bool(s.get("glow_enabled", True))
    s["glow_color_rgb"] = clamp_rgb(s.get("glow_color_rgb"), DEFAULT_SETTINGS["glow_color_rgb"])
    s["orb_color_rgb"] = clamp_rgb(s.get("orb_color_rgb"), DEFAULT_SETTINGS["orb_color_rgb"])
    font_name = str(s.get("toast_font") or "Segoe UI").strip()
    s["toast_font"] = font_name[:40] if font_name else "Segoe UI"
    tc = s.get("toast_color_rgb")
    if isinstance(tc, (list, tuple)) and len(tc) == 3:
        s["toast_color_rgb"] = clamp_rgb(tc, [255, 248, 235])
    else:
        s["toast_color_rgb"] = []
    return s


def lerp_hex(c1: tuple[int, int, int], c2: tuple[int, int, int], t: float) -> str:
    t = max(0.0, min(1.0, t))
    r = int(round(c1[0] + (c2[0] - c1[0]) * t))
    g = int(round(c1[1] + (c2[1] - c1[1]) * t))
    b = int(round(c1[2] + (c2[2] - c1[2]) * t))
    return f"#{r:02x}{g:02x}{b:02x}"


class _BLENDFUNCTION(ctypes.Structure):
    _fields_ = [
        ("BlendOp", ctypes.c_ubyte),
        ("BlendFlags", ctypes.c_ubyte),
        ("SourceConstantAlpha", ctypes.c_ubyte),
        ("AlphaFormat", ctypes.c_ubyte),
    ]


class _BITMAPINFOHEADER(ctypes.Structure):
    _fields_ = [
        ("biSize", wintypes.DWORD),
        ("biWidth", wintypes.LONG),
        ("biHeight", wintypes.LONG),
        ("biPlanes", wintypes.WORD),
        ("biBitCount", wintypes.WORD),
        ("biCompression", wintypes.DWORD),
        ("biSizeImage", wintypes.DWORD),
        ("biXPelsPerMeter", wintypes.LONG),
        ("biYPelsPerMeter", wintypes.LONG),
        ("biClrUsed", wintypes.DWORD),
        ("biClrImportant", wintypes.DWORD),
    ]


class DivineGoldenGlow:
    """True per-pixel alpha layered window rendering soft inward golden holy light + glowing corner orb."""

    def __init__(self, master: tk.Misc, width: int, height: int) -> None:
        self.w = width
        self.h = height
        self.current_alpha = -1
        self.glow_enabled = True

        self.win = tk.Toplevel(master)
        self.win.overrideredirect(True)
        self.win.geometry(f"{width}x{height}+0+0")
        self.win.attributes("-topmost", True)
        self.win.update_idletasks()

        u32 = ctypes.windll.user32
        self.hwnd = u32.GetParent(self.win.winfo_id()) or self.win.winfo_id()
        ex = u32.GetWindowLongPtrW(self.hwnd, -20)
        u32.SetWindowLongPtrW(
            self.hwnd, -20, ex | 0x00080000 | 0x00000020 | 0x08000000 | 0x00000080
        )
        u32.SetWindowDisplayAffinity(self.hwnd, 0x00000011)

        sw = max(2, width // 2)
        sh = max(2, height // 2)
        self._sw = sw
        self._sh = sh
        self._xs = np.arange(sw, dtype=np.float32)
        self._ys = np.arange(sh, dtype=np.float32)
        self._half_prog = (((sw - 1) - self._xs)[None, :] + ((sh - 1) - self._ys)[:, None]) / float(
            max(1, (sw - 1) + (sh - 1))
        )
        self._mode = "none"

        gdi32 = ctypes.windll.gdi32
        u32.GetDC.argtypes = [wintypes.HWND]
        u32.GetDC.restype = wintypes.HDC
        u32.ReleaseDC.argtypes = [wintypes.HWND, wintypes.HDC]
        u32.ReleaseDC.restype = ctypes.c_int
        gdi32.CreateCompatibleDC.argtypes = [wintypes.HDC]
        gdi32.CreateCompatibleDC.restype = wintypes.HDC
        gdi32.DeleteDC.argtypes = [wintypes.HDC]
        gdi32.DeleteDC.restype = wintypes.BOOL
        gdi32.CreateDIBSection.argtypes = [
            wintypes.HDC, ctypes.c_void_p, wintypes.UINT, ctypes.POINTER(ctypes.c_void_p), wintypes.HANDLE, wintypes.DWORD
        ]
        gdi32.CreateDIBSection.restype = wintypes.HBITMAP
        gdi32.SelectObject.argtypes = [wintypes.HDC, wintypes.HGDIOBJ]
        gdi32.SelectObject.restype = wintypes.HGDIOBJ
        gdi32.DeleteObject.argtypes = [wintypes.HGDIOBJ]
        gdi32.DeleteObject.restype = wintypes.BOOL
        u32.UpdateLayeredWindow.argtypes = [
            wintypes.HWND, wintypes.HDC, ctypes.POINTER(wintypes.POINT), ctypes.POINTER(wintypes.SIZE),
            wintypes.HDC, ctypes.POINTER(wintypes.POINT), wintypes.COLORREF, ctypes.c_void_p, wintypes.DWORD,
        ]
        u32.UpdateLayeredWindow.restype = wintypes.BOOL

        self._hdc_scr = u32.GetDC(None)
        self._hdc_mem = gdi32.CreateCompatibleDC(self._hdc_scr)
        bmi = _BITMAPINFOHEADER(
            ctypes.sizeof(_BITMAPINFOHEADER), width, -height, 1, 32, 0, 0, 0, 0, 0, 0
        )
        bits = ctypes.c_void_p()
        self._hbmp = gdi32.CreateDIBSection(
            self._hdc_mem, ctypes.byref(bmi), 0, ctypes.byref(bits), None, 0
        )
        self._old_bmp = gdi32.SelectObject(self._hdc_mem, self._hbmp)
        self._bits = bits.value
        self.rebuild(0.065, (255, 188, 42), (255, 188, 42), 22, True)
        self.set_intensity(0.0)

    def _rgba_to_premul_bgra_bytes(self, half_rgba: np.ndarray) -> bytes:
        img = Image.fromarray(half_rgba, mode="RGBA").resize(
            (self.w, self.h), Image.Resampling.BILINEAR
        )
        arr = np.array(img, dtype=np.uint16)
        a16 = arr[..., 3:4]
        bgra = np.empty((self.h, self.w, 4), dtype=np.uint8)
        bgra[..., 0] = (arr[..., 2:3] * a16 // 255).astype(np.uint8)[..., 0]
        bgra[..., 1] = (arr[..., 1:2] * a16 // 255).astype(np.uint8)[..., 0]
        bgra[..., 2] = (arr[..., 0:1] * a16 // 255).astype(np.uint8)[..., 0]
        bgra[..., 3] = arr[..., 3].astype(np.uint8)
        return bgra.tobytes()

    def rebuild(
        self,
        glow_reach_ratio: float = 0.065,
        glow_rgb: tuple[int, int, int] = (255, 188, 42),
        orb_rgb: tuple[int, int, int] = (255, 188, 42),
        orb_size: int = 22,
        glow_enabled: bool = True,
    ) -> None:
        self.glow_enabled = bool(glow_enabled)
        sw, sh = self._sw, self._sh
        glow_depth = max(14.0, min(sw, sh) * float(glow_reach_ratio))
        dx = np.minimum(self._xs, (sw - 1) - self._xs)[None, :]
        dy = np.minimum(self._ys, (sh - 1) - self._ys)[:, None]
        tx = np.clip(1.0 - dx / glow_depth, 0.0, 1.0)
        ty = np.clip(1.0 - dy / glow_depth, 0.0, 1.0)
        edge_t = 1.0 - (1.0 - tx) * (1.0 - ty)
        falloff = edge_t ** 2.8

        alpha_f = np.clip(falloff * 235.0, 0.0, 255.0) if self.glow_enabled else np.zeros((sh, sw), dtype=np.float32)
        gr, gg, gb = glow_rgb
        r_f = np.broadcast_to(gr + (255.0 - gr) * (edge_t ** 3.0), (sh, sw))
        g_f = np.broadcast_to(gg + (242.0 - gg) * (edge_t ** 3.0), (sh, sw))
        b_f = np.broadcast_to(gb + (180.0 - gb) * (edge_t ** 4.0), (sh, sw))

        self._half_rgba = np.empty((sh, sw, 4), dtype=np.uint8)
        self._half_rgba[..., 0] = np.clip(r_f, 0, 255).astype(np.uint8)
        self._half_rgba[..., 1] = np.clip(g_f, 0, 255).astype(np.uint8)
        self._half_rgba[..., 2] = np.clip(b_f, 0, 255).astype(np.uint8)
        self._half_rgba[..., 3] = alpha_f.astype(np.uint8)
        self._half_alpha_f = alpha_f
        self._full_raw = self._rgba_to_premul_bgra_bytes(self._half_rgba)
        self._dot_raw = self._build_dot_bgra_bytes(self.w, self.h, orb_rgb, orb_size)
        prev_mode = self._mode
        self._mode = "none"
        if prev_mode == "full":
            self.set_full_intensity(max(0.1, self.current_alpha / 255.0))
        elif prev_mode == "dot":
            self.set_dot_intensity(max(0.1, self.current_alpha / 255.0))

    def _build_dot_bgra_bytes(
        self,
        width: int,
        height: int,
        orb_rgb: tuple[int, int, int] = (255, 188, 42),
        orb_size: int = 22,
    ) -> bytes:
        buf = np.zeros((height, width, 4), dtype=np.uint8)
        cx, cy = width - 22, height - 58
        rad = max(8, int(orb_size))
        y0, y1 = max(0, cy - rad), min(height, cy + rad + 1)
        x0, x1 = max(0, cx - rad), min(width, cx + rad + 1)
        yy, xx = np.mgrid[y0:y1, x0:x1]
        dist = np.hypot(xx - cx, yy - cy).astype(np.float32)

        t = np.clip(1.0 - dist / float(rad), 0.0, 1.0)
        halo_a = (t ** 2.6) * 210.0
        core_t = np.clip(1.0 - dist / max(3.0, rad * 0.27), 0.0, 1.0)
        core_a = (core_t ** 1.4) * 255.0
        alpha = np.clip(np.maximum(halo_a, core_a), 0.0, 255.0)

        or_c, og_c, ob_c = orb_rgb
        r = np.clip(or_c + (255.0 - or_c) * (core_t ** 1.2), 0.0, 255.0)
        g = np.clip(og_c + (250.0 - og_c) * (core_t ** 1.2), 0.0, 255.0)
        b = np.clip(ob_c + (205.0 - ob_c) * (core_t ** 1.4), 0.0, 255.0)

        buf[y0:y1, x0:x1, 0] = (b * alpha / 255.0).astype(np.uint8)
        buf[y0:y1, x0:x1, 1] = (g * alpha / 255.0).astype(np.uint8)
        buf[y0:y1, x0:x1, 2] = (r * alpha / 255.0).astype(np.uint8)
        buf[y0:y1, x0:x1, 3] = alpha.astype(np.uint8)
        return buf.tobytes()

    def set_wrap_progress(self, eased_t: float, intensity: float = 0.88) -> None:
        if not self.glow_enabled:
            self.set_intensity(0.0)
            return
        feather = 0.12
        head = eased_t * (1.0 + feather)
        mask = np.clip((head - self._half_prog) / feather, 0.0, 1.0)
        partial = self._half_rgba.copy()
        partial[..., 3] = (self._half_alpha_f * mask).astype(np.uint8)
        raw_bytes = self._rgba_to_premul_bgra_bytes(partial)
        ctypes.memmove(self._bits, raw_bytes, len(raw_bytes))
        self._mode = "partial"
        self.current_alpha = -1
        self.set_intensity(intensity)

    def set_dot_intensity(self, intensity: float) -> None:
        if self._mode != "dot":
            ctypes.memmove(self._bits, self._dot_raw, len(self._dot_raw))
            self._mode = "dot"
            self.current_alpha = -1
        self.set_intensity(intensity)

    def set_full_intensity(self, intensity: float) -> None:
        if not self.glow_enabled:
            self.set_intensity(0.0)
            return
        if self._mode != "full":
            ctypes.memmove(self._bits, self._full_raw, len(self._full_raw))
            self._mode = "full"
            self.current_alpha = -1
        self.set_intensity(intensity)

    def set_intensity(self, intensity: float) -> None:
        alpha = max(0, min(255, int(round(intensity * 255))))
        if alpha == self.current_alpha:
            return
        self.current_alpha = alpha
        pt_dst = wintypes.POINT(0, 0)
        sz = wintypes.SIZE(self.w, self.h)
        pt_src = wintypes.POINT(0, 0)
        bf = _BLENDFUNCTION(0, 0, alpha, 1)
        ctypes.windll.user32.UpdateLayeredWindow(
            self.hwnd,
            self._hdc_scr,
            ctypes.byref(pt_dst),
            ctypes.byref(sz),
            self._hdc_mem,
            ctypes.byref(pt_src),
            0,
            ctypes.byref(bf),
            2,
        )

    def close(self) -> None:
        try:
            ctypes.windll.gdi32.SelectObject(self._hdc_mem, self._old_bmp)
            ctypes.windll.gdi32.DeleteObject(self._hbmp)
            ctypes.windll.gdi32.DeleteDC(self._hdc_mem)
            ctypes.windll.user32.ReleaseDC(0, self._hdc_scr)
        except Exception:
            pass


class GoldenCameraPreview:
    """Per-pixel-alpha layered camera preview supporting circle, triangle, square, or rectangle with holy-gold halo."""

    def __init__(
        self,
        master: tk.Misc,
        screen_w: int,
        screen_h: int,
        pw: int = 180,
        ph: int = 180,
        offset_x: int = 22,
        offset_y: int = 92,
        shape: str = "circle",
        glow_rgb: tuple[int, int, int] = (255, 212, 78),
        glow_enabled: bool = True,
    ) -> None:
        self.screen_w = screen_w
        self.screen_h = screen_h
        self.pad = 16
        self.shape = shape if shape in ("circle", "triangle", "square", "rectangle") else "circle"
        self.glow_rgb = glow_rgb
        self.glow_enabled = glow_enabled
        self.offset_x = offset_x
        self.offset_y = offset_y

        self.win = tk.Toplevel(master)
        self.win.overrideredirect(True)
        self.win.attributes("-topmost", True)
        self.win.update_idletasks()

        u32 = ctypes.windll.user32
        self.hwnd = u32.GetParent(self.win.winfo_id()) or self.win.winfo_id()
        ex = u32.GetWindowLongPtrW(self.hwnd, -20)
        u32.SetWindowLongPtrW(
            self.hwnd, -20, ex | 0x00080000 | 0x00000020 | 0x08000000 | 0x00000080
        )
        u32.SetWindowDisplayAffinity(self.hwnd, 0x00000011)

        gdi32 = ctypes.windll.gdi32
        self._hdc_scr = u32.GetDC(0)
        self._hdc_mem = gdi32.CreateCompatibleDC(self._hdc_scr)
        self._hbmp = None
        self._old_bmp = None
        self._bits = None
        self._last_frame_rgba: np.ndarray | None = None
        self.resize(pw, offset_x, offset_y)
        self.hide()

    def resize(self, size: int, offset_x: int | None = None, offset_y: int | None = None) -> None:
        size = max(100, min(360, int(size)))
        if offset_x is not None:
            self.offset_x = max(0, min(1600, int(offset_x)))
        if offset_y is not None:
            self.offset_y = max(0, min(900, int(offset_y)))
        self.pw = size
        self.ph = int(round(size * 0.75)) if self.shape == "rectangle" else size
        self.w = self.pw + self.pad * 2
        self.h = self.ph + self.pad * 2
        self.win_x = max(0, self.screen_w - self.offset_x - self.pw - self.pad)
        self.win_y = max(0, self.screen_h - self.offset_y - self.ph - self.pad)
        self.win.geometry(f"{self.w}x{self.h}+{self.win_x}+{self.win_y}")

        gdi32 = ctypes.windll.gdi32
        if self._hbmp is not None:
            gdi32.SelectObject(self._hdc_mem, self._old_bmp)
            gdi32.DeleteObject(self._hbmp)

        bmi = _BITMAPINFOHEADER()
        bmi.biSize = ctypes.sizeof(_BITMAPINFOHEADER)
        bmi.biWidth = self.w
        bmi.biHeight = -self.h
        bmi.biPlanes = 1
        bmi.biBitCount = 32
        bmi.biCompression = 0
        bits = ctypes.c_void_p()
        self._hbmp = gdi32.CreateDIBSection(
            self._hdc_mem, ctypes.byref(bmi), 0, ctypes.byref(bits), None, 0
        )
        self._bits = bits.value
        self._old_bmp = gdi32.SelectObject(self._hdc_mem, self._hbmp)

        yy, xx = np.mgrid[0:self.h, 0:self.w]
        self._xx = xx.astype(np.float32)
        self._yy = yy.astype(np.float32)

    def _shape_sdf(self, cx: float, cy: float, cur_w: float, cur_h: float) -> np.ndarray:
        px = self._xx + 0.5 - cx
        py = self._yy + 0.5 - cy
        if self.shape in ("square", "rectangle"):
            hw = cur_w * 0.5
            hh = cur_h * 0.5
            rad = float(max(4, min(14, int(min(cur_w, cur_h)) // 5)))
            dx = np.abs(px) - (hw - rad)
            dy = np.abs(py) - (hh - rad)
            return np.hypot(np.maximum(dx, 0.0), np.maximum(dy, 0.0)) + np.minimum(np.maximum(dx, dy), 0.0) - rad
        if self.shape == "triangle":
            r = min(cur_w, cur_h) * 0.48
            qx = np.abs(px)
            qy = -(py - r * 0.14)
            k = math.sqrt(3.0)
            qx = qx - r
            qy = qy + r / k
            cond = (qx + k * qy) > 0.0
            nx = np.where(cond, (qx - k * qy) * 0.5, qx)
            ny = np.where(cond, (-k * qx - qy) * 0.5, qy)
            nx = nx - np.clip(nx, -2.0 * r, 0.0)
            return -np.hypot(nx, ny) * np.sign(ny)
        return np.hypot(px, py) - (min(cur_w, cur_h) * 0.5)

    def build_rgba(
        self,
        src_img: Image.Image,
        cur_w: int,
        cur_h: int,
        pulse: float,
        point_xy: tuple[int, int] = (-1, -1),
        highlights: list[tuple[tuple[float, float, float, float], tuple[int, int, int]]] | None = None,
    ) -> np.ndarray:
        if self.shape == "rectangle":
            cw = max(14, int(cur_w))
            ch = max(10, int(round(cw * (self.ph / max(1, self.pw)))))
        else:
            cw = ch = max(14, min(int(cur_w), int(cur_h)))
        x1 = float(self.pad + self.pw)
        y1 = float(self.pad + self.ph)
        x0 = x1 - float(cw)
        y0 = y1 - float(ch)
        cx = (x0 + x1) * 0.5
        cy = (y0 + y1) * 0.5

        sdf = self._shape_sdf(cx, cy, float(cw), float(ch))
        cam_alpha = np.clip(0.5 - sdf / 1.2, 0.0, 1.0)

        if self.glow_enabled:
            glow_reach = 13.0
            gt = np.clip(1.0 - np.maximum(sdf, 0.0) / glow_reach, 0.0, 1.0)
            halo_alpha = (gt ** 2.5) * (0.78 + 0.16 * pulse)
            inner_edge = np.exp(-((np.maximum(-sdf, 0.0)) / 1.4) ** 2) * 0.35
        else:
            halo_alpha = np.zeros_like(cam_alpha)
            inner_edge = np.zeros_like(cam_alpha)

        if self.shape == "rectangle":
            src_fit = src_img  # Full field of view, no center crop
        else:
            sw, sh = src_img.size
            side = min(sw, sh)
            if sw != sh:
                sx0 = (sw - side) // 2
                sy0 = (sh - side) // 2
                src_fit = src_img.crop((sx0, sy0, sx0 + side, sy0 + side))
            else:
                src_fit = src_img

        rgba = np.zeros((self.h, self.w, 4), dtype=np.float32)
        resized = src_fit.resize((cw, ch), Image.Resampling.LANCZOS)
        ix0, iy0 = int(round(x0)), int(round(y0))
        rgba[iy0 : iy0 + ch, ix0 : ix0 + cw, :3] = np.asarray(resized, dtype=np.float32)

        gr, gg, gb = self.glow_rgb
        gold_r = min(255.0, gr + 15.0 * pulse)
        gold_g = min(255.0, gg + 24.0 * pulse)
        gold_b = min(255.0, gb + 42.0 * pulse)
        total_a = np.clip(np.maximum(cam_alpha, halo_alpha), 0.0, 1.0)
        gold_weight = np.where(cam_alpha > 0.85, inner_edge, 1.0) if self.glow_enabled else 0.0
        rgba[..., 0] = rgba[..., 0] * (1.0 - gold_weight) + gold_r * gold_weight
        rgba[..., 1] = rgba[..., 1] * (1.0 - gold_weight) + gold_g * gold_weight
        rgba[..., 2] = rgba[..., 2] * (1.0 - gold_weight) + gold_b * gold_weight
        rgba[..., 3] = total_a * 255.0

        if highlights and cw >= 90:
            for box_sq, (hr, hg, hb) in highlights:
                bx0, by0, bx1, by1 = box_sq
                hx0, hy0 = x0 + bx0 * cw, y0 + by0 * ch
                hx1, hy1 = x0 + bx1 * cw, y0 + by1 * ch
                hw_b = max(6.0, (hx1 - hx0) * 0.5)
                hh_b = max(6.0, (hy1 - hy0) * 0.5)
                hrad = min(10.0, hw_b * 0.4, hh_b * 0.4)
                hdx = np.abs(self._xx + 0.5 - (hx0 + hx1) * 0.5) - (hw_b - hrad)
                hdy = np.abs(self._yy + 0.5 - (hy0 + hy1) * 0.5) - (hh_b - hrad)
                hsdf = np.hypot(np.maximum(hdx, 0.0), np.maximum(hdy, 0.0)) + np.minimum(np.maximum(hdx, hdy), 0.0) - hrad
                ad = np.abs(hsdf)
                hl_a = np.clip(
                    np.exp(-((ad / 2.2) ** 2)) * 0.92 + np.exp(-((ad / 6.5) ** 2)) * (0.38 + 0.14 * pulse),
                    0.0,
                    1.0,
                ) * cam_alpha
                rgba[..., 0] = rgba[..., 0] * (1.0 - hl_a) + float(hr) * hl_a
                rgba[..., 1] = rgba[..., 1] * (1.0 - hl_a) + float(hg) * hl_a
                rgba[..., 2] = rgba[..., 2] * (1.0 - hl_a) + float(hb) * hl_a

        px_1000, py_1000 = point_xy
        if 0 <= px_1000 <= 1000 and 0 <= py_1000 <= 1000 and cw >= 110:
            mx = x0 + (px_1000 / 1000.0) * cw
            my = y0 + (py_1000 / 1000.0) * ch
            mdist = np.hypot(self._xx + 0.5 - mx, self._yy + 0.5 - my)
            ring_a = np.exp(-((mdist - 7.0) / 1.4) ** 2) * 0.95
            dot_a = np.clip(1.0 - mdist / 3.2, 0.0, 1.0)
            m_a = np.clip(np.maximum(ring_a, dot_a), 0.0, 1.0) * cam_alpha
            rgba[..., 0] = rgba[..., 0] * (1.0 - m_a) + 255.0 * m_a
            rgba[..., 1] = rgba[..., 1] * (1.0 - m_a) + 236.0 * m_a
            rgba[..., 2] = rgba[..., 2] * (1.0 - m_a) + 140.0 * m_a
            rgba[..., 3] = np.maximum(rgba[..., 3], m_a * 255.0)

        out = np.clip(rgba, 0.0, 255.0).astype(np.uint8)
        self._last_frame_rgba = out
        return out

    def render(
        self,
        src_img: Image.Image,
        cur_w: int,
        cur_h: int,
        pulse: float,
        point_xy: tuple[int, int] = (-1, -1),
        highlights: list[tuple[tuple[float, float, float, float], tuple[int, int, int]]] | None = None,
    ) -> None:
        rgba = self.build_rgba(src_img, cur_w, cur_h, pulse, point_xy, highlights)
        arr = rgba.astype(np.uint16)
        a16 = arr[..., 3:4]
        bgra = np.empty((self.h, self.w, 4), dtype=np.uint8)
        bgra[..., 0] = (arr[..., 2:3] * a16 // 255).astype(np.uint8)[..., 0]
        bgra[..., 1] = (arr[..., 1:2] * a16 // 255).astype(np.uint8)[..., 0]
        bgra[..., 2] = (arr[..., 0:1] * a16 // 255).astype(np.uint8)[..., 0]
        bgra[..., 3] = rgba[..., 3]
        raw = bgra.tobytes()
        ctypes.memmove(self._bits, raw, len(raw))
        pt_dst = wintypes.POINT(self.win_x, self.win_y)
        sz = wintypes.SIZE(self.w, self.h)
        pt_src = wintypes.POINT(0, 0)
        bf = _BLENDFUNCTION(0, 0, 255, 1)
        ctypes.windll.user32.UpdateLayeredWindow(
            self.hwnd,
            self._hdc_scr,
            ctypes.byref(pt_dst),
            ctypes.byref(sz),
            self._hdc_mem,
            ctypes.byref(pt_src),
            0,
            ctypes.byref(bf),
            2,
        )

    def hide(self) -> None:
        pt_dst = wintypes.POINT(self.win_x, self.win_y)
        sz = wintypes.SIZE(self.w, self.h)
        pt_src = wintypes.POINT(0, 0)
        bf = _BLENDFUNCTION(0, 0, 0, 1)
        ctypes.windll.user32.UpdateLayeredWindow(
            self.hwnd,
            self._hdc_scr,
            ctypes.byref(pt_dst),
            ctypes.byref(sz),
            self._hdc_mem,
            ctypes.byref(pt_src),
            0,
            ctypes.byref(bf),
            2,
        )

    def close(self) -> None:
        try:
            ctypes.windll.gdi32.SelectObject(self._hdc_mem, self._old_bmp)
            ctypes.windll.gdi32.DeleteObject(self._hbmp)
            ctypes.windll.gdi32.DeleteDC(self._hdc_mem)
            ctypes.windll.user32.ReleaseDC(0, self._hdc_scr)
        except Exception:
            pass
