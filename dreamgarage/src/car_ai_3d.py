from __future__ import annotations

from typing import Optional

import numpy as np
from PIL import Image, ImageDraw

from find_car_photo import remove_background

DEFAULT_PROFILE = [0.44, 0.54, 0.62, 0.98, 1.0, 0.88, 0.64, 0.54]


def cutout_and_trim(img: Image.Image) -> Image.Image:
    """Run rembg U2-Net AI to remove background and crop tightly to the car."""
    cut = remove_background(img.convert("RGB")).convert("RGBA")
    alpha = np.array(cut)[:, :, 3]
    ys, xs = np.where(alpha > 24)
    if len(xs) > 20 and len(ys) > 20:
        cut = cut.crop((int(xs.min()), int(ys.min()), int(xs.max()) + 1, int(ys.max()) + 1))
    return cut


def extract_side_profile(cutout_rgba: Image.Image, slices: int = 8) -> list[float]:
    """Measure normalized top height y(z) from an AI-cutout side-view RGBA image."""
    alpha = np.array(cutout_rgba.convert("RGBA"))[:, :, 3]
    h, w = alpha.shape
    if h < 8 or w < slices:
        return list(DEFAULT_PROFILE)

    profile: list[float] = []
    step = w / slices
    for i in range(slices):
        x0 = int(i * step)
        x1 = max(x0 + 1, int((i + 1) * step))
        col_ys = np.where(alpha[:, x0:x1] > 24)[0]
        if len(col_ys) == 0:
            profile.append(DEFAULT_PROFILE[min(i, len(DEFAULT_PROFILE) - 1)])
        else:
            top_norm = 1.0 - (float(col_ys.min()) / float(h))
            profile.append(max(0.28, min(1.0, top_norm)))
    return profile


def extract_paint_color(img: Image.Image) -> tuple[int, int, int]:
    """Extract the car's dominant paint RGB from opaque, non-black/non-white body pixels."""
    arr = np.array(img.convert("RGBA").resize((96, 64), Image.Resampling.BILINEAR))
    alpha = arr[:, :, 3] > 180
    rgb = arr[:, :, :3].astype(np.float32)
    lum = rgb.mean(axis=2)
    # Focus on mid-tone body paint pixels (exclude dark tires/shadows and blown highlights)
    mask = alpha & (lum > 35) & (lum < 225)
    if np.count_nonzero(mask) < 20:
        mask = alpha
    if np.count_nonzero(mask) == 0:
        return (59, 130, 246)
    med = np.median(rgb[mask], axis=0)
    return (int(med[0]), int(med[1]), int(med[2]))


def _shaded_tex(rgb: tuple[int, int, int], normal: np.ndarray) -> Image.Image:
    light = np.array([0.45, 0.80, 0.40], dtype=np.float64)
    light /= np.linalg.norm(light)
    diff = max(0.35, min(1.15, 0.55 + 0.55 * float(np.dot(normal, light))))
    c = tuple(max(0, min(255, int(ch * diff))) for ch in rgb)
    return Image.new("RGBA", (32, 32), (*c, 255))


def _quad_normal(pts: list[np.ndarray]) -> np.ndarray:
    n = np.cross(pts[1] - pts[0], pts[3] - pts[0])
    norm = float(np.linalg.norm(n))
    return n / norm if norm > 1e-6 else np.array([0.0, 1.0, 0.0])


def _make_wheel_tex() -> Image.Image:
    im = Image.new("RGBA", (64, 64), (0, 0, 0, 0))
    d = ImageDraw.Draw(im)
    d.ellipse([2, 2, 61, 61], fill=(18, 20, 24, 255), outline=(45, 50, 60, 255), width=3)
    d.ellipse([16, 16, 47, 47], fill=(120, 128, 142, 255), outline=(65, 72, 84, 255), width=2)
    d.ellipse([26, 26, 37, 37], fill=(35, 40, 48, 255))
    return im


WHEEL_TEX = _make_wheel_tex()
GLASS_TEX = Image.new("RGBA", (32, 32), (22, 32, 46, 245))
HEADLIGHT_TEX = Image.new("RGBA", (32, 16), (235, 245, 255, 255))
TAILLIGHT_TEX = Image.new("RGBA", (32, 16), (220, 32, 40, 255))
GRILLE_TEX = Image.new("RGBA", (32, 16), (18, 20, 26, 255))


def build_contoured_car_faces(
    center: tuple[float, float, float],
    size: tuple[float, float, float],
    textures: dict[str, Image.Image],
    profile: Optional[list[float]] = None,
    paint_rgb: tuple[int, int, int] = (59, 130, 246),
) -> list[tuple[list[np.ndarray], np.ndarray, Image.Image]]:
    """Build a shaded 3D car mesh (body, cabin, glass, wheels, lights) from AI-extracted data."""
    prof = profile if profile and len(profile) >= 6 else DEFAULT_PROFILE
    cx, cy, cz = center
    hx, hy, hz = size[0] / 2.0, size[1] / 2.0, size[2] / 2.0
    y_bot = cy - hy + 0.14  # Ground clearance above floor
    h_full = hy * 2.0 - 0.14

    z_f = cz + hz
    z_hood = cz + hz * 0.40
    z_wind = cz + hz * 0.12
    z_roof_end = cz - hz * 0.36
    z_rglass = cz - hz * 0.72
    z_b = cz - hz

    y_bump = y_bot + h_full * prof[0]
    y_belt = y_bot + h_full * prof[2]
    y_roof = y_bot + h_full * max(prof[3], prof[4], 0.90)
    y_trunk = y_bot + h_full * prof[-2]
    y_rear = y_bot + h_full * prof[-1]
    hx_cab = hx * 0.84

    faces: list[tuple[list[np.ndarray], np.ndarray, Image.Image]] = []

    def add_quad(pts: list[np.ndarray], tex: Optional[Image.Image] = None) -> None:
        n = _quad_normal(pts)
        faces.append((pts, n, tex if tex is not None else _shaded_tex(paint_rgb, n)))

    # Lower body (front, rear, sides) + upper cabin
    add_quad([
        np.array([cx - hx, y_bump, z_f]), np.array([cx + hx, y_bump, z_f]),
        np.array([cx + hx, y_bot, z_f]), np.array([cx - hx, y_bot, z_f]),
    ], textures["front"] if textures.get("front") and textures["front"].size[0] > 64 else None)
    add_quad([
        np.array([cx - hx, y_belt, z_hood]), np.array([cx + hx, y_belt, z_hood]),
        np.array([cx + hx, y_bump, z_f]), np.array([cx - hx, y_bump, z_f]),
    ])
    add_quad([
        np.array([cx - hx_cab, y_roof, z_wind]), np.array([cx + hx_cab, y_roof, z_wind]),
        np.array([cx + hx, y_belt, z_hood]), np.array([cx - hx, y_belt, z_hood]),
    ], GLASS_TEX)
    add_quad([
        np.array([cx - hx_cab, y_roof, z_roof_end]), np.array([cx + hx_cab, y_roof, z_roof_end]),
        np.array([cx + hx_cab, y_roof, z_wind]), np.array([cx - hx_cab, y_roof, z_wind]),
    ])
    add_quad([
        np.array([cx - hx, y_trunk, z_rglass]), np.array([cx + hx, y_trunk, z_rglass]),
        np.array([cx + hx_cab, y_roof, z_roof_end]), np.array([cx - hx_cab, y_roof, z_roof_end]),
    ], GLASS_TEX)
    add_quad([
        np.array([cx - hx, y_rear, z_b]), np.array([cx + hx, y_rear, z_b]),
        np.array([cx + hx, y_trunk, z_rglass]), np.array([cx - hx, y_trunk, z_rglass]),
    ])
    add_quad([
        np.array([cx + hx, y_rear, z_b]), np.array([cx - hx, y_rear, z_b]),
        np.array([cx - hx, y_bot, z_b]), np.array([cx + hx, y_bot, z_b]),
    ], textures["back"] if textures.get("back") and textures["back"].size[0] > 64 else None)

    # Lower body sides (+X right, -X left) + cabin side glass
    add_quad([
        np.array([cx + hx, y_belt, z_f]), np.array([cx + hx, y_belt, z_b]),
        np.array([cx + hx, y_bot, z_b]), np.array([cx + hx, y_bot, z_f]),
    ])
    add_quad([
        np.array([cx + hx_cab, y_roof, z_wind]), np.array([cx + hx_cab, y_roof, z_roof_end]),
        np.array([cx + hx, y_trunk, z_rglass]), np.array([cx + hx, y_belt, z_hood]),
    ], GLASS_TEX)
    add_quad([
        np.array([cx - hx, y_belt, z_b]), np.array([cx - hx, y_belt, z_f]),
        np.array([cx - hx, y_bot, z_f]), np.array([cx - hx, y_bot, z_b]),
    ])
    add_quad([
        np.array([cx - hx_cab, y_roof, z_roof_end]), np.array([cx - hx_cab, y_roof, z_wind]),
        np.array([cx - hx, y_belt, z_hood]), np.array([cx - hx, y_trunk, z_rglass]),
    ], GLASS_TEX)

    # Headlights, grille, and taillights
    hl_y0, hl_y1 = y_bot + h_full * 0.20, y_bot + h_full * 0.34
    for sx in (-1.0, 1.0):
        x_in, x_out = cx + sx * hx * 0.45, cx + sx * hx * 0.88
        pts = [
            np.array([min(x_in, x_out), hl_y1, z_f + 0.02]),
            np.array([max(x_in, x_out), hl_y1, z_f + 0.02]),
            np.array([max(x_in, x_out), hl_y0, z_f + 0.02]),
            np.array([min(x_in, x_out), hl_y0, z_f + 0.02]),
        ]
        add_quad(pts, HEADLIGHT_TEX)
        pts_r = [
            np.array([max(x_in, x_out), hl_y1 + 0.06, z_b - 0.02]),
            np.array([min(x_in, x_out), hl_y1 + 0.06, z_b - 0.02]),
            np.array([min(x_in, x_out), hl_y0 + 0.06, z_b - 0.02]),
            np.array([max(x_in, x_out), hl_y0 + 0.06, z_b - 0.02]),
        ]
        add_quad(pts_r, TAILLIGHT_TEX)

    # 4 Wheels (just outside lower body sides)
    wr = 0.33
    wy_mid = y_bot + 0.14
    for wz in (cz + hz * 0.60, cz - hz * 0.60):
        add_quad([
            np.array([cx + hx + 0.03, wy_mid + wr, wz + wr]),
            np.array([cx + hx + 0.03, wy_mid + wr, wz - wr]),
            np.array([cx + hx + 0.03, wy_mid - wr, wz - wr]),
            np.array([cx + hx + 0.03, wy_mid - wr, wz + wr]),
        ], WHEEL_TEX)
        add_quad([
            np.array([cx - hx - 0.03, wy_mid + wr, wz - wr]),
            np.array([cx - hx - 0.03, wy_mid + wr, wz + wr]),
            np.array([cx - hx - 0.03, wy_mid - wr, wz + wr]),
            np.array([cx - hx - 0.03, wy_mid - wr, wz - wr]),
        ], WHEEL_TEX)

    return faces
