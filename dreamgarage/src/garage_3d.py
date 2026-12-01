from __future__ import annotations

import math
import threading
from dataclasses import dataclass
from pathlib import Path
from typing import Optional

import customtkinter as ctk
import numpy as np
from PIL import Image, ImageDraw, ImageFont, ImageTk

from src.car_ai_3d import (
    build_contoured_car_faces,
    cutout_and_trim,
    extract_paint_color,
    extract_side_profile,
)
from src.db import GarageDB, Vehicle
from src.image_service import ImageService

ROLE_COLORS = {
    "Daily": (37, 99, 235),
    "Track": (220, 38, 38),
    "Weekend": (5, 150, 105),
    "Project": (217, 119, 6),
    "Show": (124, 58, 237),
}


def _perspective_coeffs(
    dst_pts: list[tuple[float, float]], src_size: tuple[int, int]
) -> tuple[float, ...]:
    """Compute PIL PERSPECTIVE coefficients mapping dst quad -> src rectangle."""
    sw, sh = src_size
    src_pts = [(0.0, 0.0), (float(sw), 0.0), (float(sw), float(sh)), (0.0, float(sh))]
    matrix = []
    rhs = []
    for (x, y), (u, v) in zip(dst_pts, src_pts):
        matrix.append([x, y, 1.0, 0.0, 0.0, 0.0, -u * x, -u * y])
        matrix.append([0.0, 0.0, 0.0, x, y, 1.0, -v * x, -v * y])
        rhs.extend([u, v])
    coeffs = np.linalg.solve(np.array(matrix, dtype=np.float64), np.array(rhs, dtype=np.float64))
    return tuple(float(c) for c in coeffs)


def _make_placeholder_tex(label: str, accent: tuple[int, int, int]) -> Image.Image:
    img = Image.new("RGBA", (256, 160), (26, 32, 44, 255))
    draw = ImageDraw.Draw(img)
    draw.rectangle([0, 0, 256, 10], fill=(*accent, 255))
    draw.rectangle([2, 2, 253, 157], outline=(55, 65, 85, 255), width=2)
    font = ImageFont.load_default()
    draw.text((128, 80), label, fill=(220, 226, 236, 255), anchor="mm", font=font)
    return img


def _load_face_tex(path: str, label: str, accent: tuple[int, int, int]) -> Image.Image:
    if path and Path(path).exists():
        try:
            with Image.open(path) as im:
                rgba = im.convert("RGBA")
            rgba.thumbnail((320, 220), Image.Resampling.BILINEAR)
            return rgba
        except Exception:
            pass
    return _make_placeholder_tex(label, accent)


@dataclass
class CarCube3D:
    vehicle: Vehicle
    center: tuple[float, float, float]
    size: tuple[float, float, float]
    textures: dict[str, Image.Image]
    profile: Optional[list[float]] = None
    paint_rgb: tuple[int, int, int] = (59, 130, 246)


class Garage3DRenderer:
    """Pure-Python NumPy + Pillow 3D perspective renderer for the walkable garage."""

    def __init__(self, width: int = 920, height: int = 560) -> None:
        self.width = width
        self.height = height
        self.fov = 540.0
        self.cam_pos = np.array([0.0, 1.65, 8.5], dtype=np.float64)
        self.yaw = 0.0
        self.pitch = -0.05
        self.font = ImageFont.load_default()
        self.wallpaper = self._load_wallpaper()

    def _load_wallpaper(self) -> Optional[Image.Image]:
        wp_path = Path(__file__).resolve().parent / "static" / "garage_wallpaper.jpg"
        if not wp_path.exists():
            return None
        try:
            with Image.open(wp_path) as im:
                rgba = im.convert("RGBA")
            rgba.thumbnail((720, 420), Image.Resampling.BILINEAR)
            return rgba
        except Exception:
            return None

    def _warp_quad(
        self, frame: Image.Image, pts_2d: list[tuple[float, float]], tex: Image.Image
    ) -> None:
        xs = [p[0] for p in pts_2d]
        ys = [p[1] for p in pts_2d]
        bx0 = max(0, int(math.floor(min(xs))))
        by0 = max(0, int(math.floor(min(ys))))
        bx1 = min(self.width, int(math.ceil(max(xs))))
        by1 = min(self.height, int(math.ceil(max(ys))))
        bw, bh = bx1 - bx0, by1 - by0
        if bw < 2 or bh < 2 or bw > self.width * 2 or bh > self.height * 2:
            return

        local_pts = [(p[0] - bx0, p[1] - by0) for p in pts_2d]
        try:
            coeffs = _perspective_coeffs(local_pts, tex.size)
            warped = tex.transform(
                (bw, bh),
                Image.Transform.PERSPECTIVE,
                coeffs,
                Image.Resampling.BILINEAR,
            )
            frame.paste(warped, (bx0, by0), warped)
        except Exception:
            return

    def _to_cam(self, pt: np.ndarray) -> np.ndarray:
        rel = pt - self.cam_pos
        cy, sy = math.cos(self.yaw), math.sin(self.yaw)
        cp, sp = math.cos(self.pitch), math.sin(self.pitch)

        # +yaw turns right (fwd = [sin(yaw), 0, -cos(yaw)]), +pitch looks up.
        x_cam = rel[0] * cy + rel[2] * sy
        z_fwd = rel[0] * sy - rel[2] * cy
        y_cam = rel[1] * cp - z_fwd * sp
        depth = rel[1] * sp + z_fwd * cp
        return np.array([x_cam, y_cam, depth], dtype=np.float64)

    def _project_point(self, pt: np.ndarray) -> Optional[tuple[float, float, float]]:
        cam = self._to_cam(pt)
        depth = cam[2]
        if depth <= 0.18:
            return None
        sx = self.width * 0.5 + (cam[0] / depth) * self.fov
        sy_px = self.height * 0.5 - (cam[1] / depth) * self.fov
        return (sx, sy_px, depth)

    def _clip_line_z(
        self, a: np.ndarray, b: np.ndarray
    ) -> Optional[tuple[tuple[float, float], tuple[float, float]]]:
        ca, cb = self._to_cam(a), self._to_cam(b)
        near = 0.2
        if ca[2] < near and cb[2] < near:
            return None
        if ca[2] < near:
            t = (near - ca[2]) / (cb[2] - ca[2])
            ca = ca + t * (cb - ca)
        elif cb[2] < near:
            t = (near - cb[2]) / (ca[2] - cb[2])
            cb = cb + t * (ca - cb)

        pa = (self.width * 0.5 + (ca[0] / ca[2]) * self.fov, self.height * 0.5 - (ca[1] / ca[2]) * self.fov)
        pb = (self.width * 0.5 + (cb[0] / cb[2]) * self.fov, self.height * 0.5 - (cb[1] / cb[2]) * self.fov)
        return (pa, pb)

    def _draw_room(
        self,
        frame: Image.Image,
        draw: ImageDraw.ImageDraw,
        bounds: tuple[float, float, float, float],
    ) -> None:
        min_x, max_x, min_z, max_z = bounds
        draw.rectangle([0, 0, self.width, self.height], fill=(12, 15, 22, 255))

        floor_corners = [
            np.array([min_x, 0.0, min_z]),
            np.array([max_x, 0.0, min_z]),
            np.array([max_x, 0.0, max_z]),
            np.array([min_x, 0.0, max_z]),
        ]
        wall_h = 4.8
        walls = [
            (floor_corners[0], floor_corners[1], np.array([0.0, 0.0, 1.0])),   # Back wall
            (floor_corners[1], floor_corners[2], np.array([-1.0, 0.0, 0.0])),  # Right wall
            (floor_corners[2], floor_corners[3], np.array([0.0, 0.0, -1.0])),  # Front wall
            (floor_corners[3], floor_corners[0], np.array([1.0, 0.0, 0.0])),   # Left wall
        ]

        # Paint the wallpaper onto the 3D walls in true perspective (mirror alternating walls for seamless corners).
        if self.wallpaper is not None:
            wp_w, wp_h = self.wallpaper.size
            for wall_idx, (a, b, normal) in enumerate(walls):
                mid = (a + b) * 0.5 + np.array([0.0, wall_h * 0.5, 0.0])
                if float(np.dot(self.cam_pos - mid, normal)) <= 0.0:
                    continue
                ca, cb = self._to_cam(a), self._to_cam(b)
                near = 0.25
                if ca[2] < near and cb[2] < near:
                    continue
                pa_3d, pb_3d = a.copy(), b.copy()
                u0, u1 = 0.0, 1.0
                if ca[2] < near:
                    t = (near - ca[2]) / (cb[2] - ca[2])
                    pa_3d = a + t * (b - a)
                    u0 = t
                elif cb[2] < near:
                    t = (near - cb[2]) / (ca[2] - cb[2])
                    pb_3d = b + t * (a - b)
                    u1 = 1.0 - t

                tl = self._project_point(pa_3d + np.array([0.0, wall_h, 0.0]))
                tr = self._project_point(pb_3d + np.array([0.0, wall_h, 0.0]))
                br = self._project_point(pb_3d)
                bl = self._project_point(pa_3d)
                if tl and tr and br and bl:
                    src_wp = (
                        self.wallpaper.transpose(Image.Transpose.FLIP_LEFT_RIGHT)
                        if wall_idx % 2 == 1
                        else self.wallpaper
                    )
                    x_crop0 = max(0, min(wp_w - 2, int(u0 * wp_w)))
                    x_crop1 = max(x_crop0 + 2, min(wp_w, int(u1 * wp_w)))
                    wall_tex = src_wp.crop((x_crop0, 0, x_crop1, wp_h))
                    self._warp_quad(
                        frame,
                        [(tl[0], tl[1]), (tr[0], tr[1]), (br[0], br[1]), (bl[0], bl[1])],
                        wall_tex,
                    )

        # Grid lines on floor
        step = 2.0
        x = min_x
        while x <= max_x + 0.01:
            seg = self._clip_line_z(np.array([x, 0.0, min_z]), np.array([x, 0.0, max_z]))
            if seg:
                draw.line([seg[0], seg[1]], fill=(30, 41, 59, 255), width=1)
            x += step
        z = min_z
        while z <= max_z + 0.01:
            seg = self._clip_line_z(np.array([min_x, 0.0, z]), np.array([max_x, 0.0, z]))
            if seg:
                draw.line([seg[0], seg[1]], fill=(30, 41, 59, 255), width=1)
            z += step

        # Wall borders & ceiling lights
        for a, b, _ in walls:
            top_a = a + np.array([0.0, wall_h, 0.0])
            top_b = b + np.array([0.0, wall_h, 0.0])
            for p0, p1 in [(a, b), (top_a, top_b), (a, top_a)]:
                seg = self._clip_line_z(p0, p1)
                if seg:
                    draw.line([seg[0], seg[1]], fill=(51, 65, 85, 255), width=2)

        for lz in range(int(min_z) + 3, int(max_z), 6):
            seg = self._clip_line_z(
                np.array([min_x * 0.6, wall_h - 0.1, float(lz)]),
                np.array([max_x * 0.6, wall_h - 0.1, float(lz)]),
            )
            if seg:
                draw.line([seg[0], seg[1]], fill=(226, 232, 240, 255), width=4)

    def render(
        self, cars: list[CarCube3D], bounds: tuple[float, float, float, float]
    ) -> tuple[Image.Image, list[tuple[tuple[float, float, float, float], Vehicle]]]:
        frame = Image.new("RGBA", (self.width, self.height), (12, 15, 22, 255))
        draw = ImageDraw.Draw(frame)
        self._draw_room(frame, draw, bounds)

        # Collect all visible textured faces across all cars, then depth-sort back-to-front.
        face_jobs: list[tuple[float, list[tuple[float, float]], Image.Image]] = []
        hitboxes: list[tuple[float, tuple[float, float, float, float], Vehicle]] = []
        labels: list[tuple[float, float, float, Vehicle]] = []

        for car in cars:
            cx, cy, cz = car.center
            hx, hy, hz = car.size[0] / 2, car.size[1] / 2, car.size[2] / 2

            # Bay floor rectangle
            bay = [
                np.array([cx - hx - 0.45, 0.01, cz - hz - 0.45]),
                np.array([cx + hx + 0.45, 0.01, cz - hz - 0.45]),
                np.array([cx + hx + 0.45, 0.01, cz + hz + 0.45]),
                np.array([cx - hx - 0.45, 0.01, cz + hz + 0.45]),
            ]
            for i in range(4):
                seg = self._clip_line_z(bay[i], bay[(i + 1) % 4])
                if seg:
                    draw.line([seg[0], seg[1]], fill=(59, 130, 246, 255), width=2)

            all_xs, all_ys = [], []
            min_depth = 999.0
            for corners, normal, tex in build_contoured_car_faces(
                car.center, car.size, car.textures, car.profile, car.paint_rgb
            ):
                face_center = sum(corners) / 4.0
                to_cam = self.cam_pos - face_center
                if float(np.dot(to_cam, normal)) <= 0.0:
                    continue  # Back-face culled

                proj = [self._project_point(c) for c in corners]
                if any(p is None for p in proj):
                    continue
                pts_2d = [(p[0], p[1]) for p in proj if p is not None]
                avg_z = sum(p[2] for p in proj if p is not None) / 4.0
                min_depth = min(min_depth, avg_z)
                all_xs.extend(p[0] for p in pts_2d)
                all_ys.extend(p[1] for p in pts_2d)
                face_jobs.append((avg_z, pts_2d, tex))

            if all_xs and all_ys:
                hitboxes.append(
                    (min_depth, (min(all_xs), min(all_ys), max(all_xs), max(all_ys)), car.vehicle)
                )

            lbl_proj = self._project_point(np.array([cx, cy + hy + 0.55, cz]))
            if lbl_proj is not None:
                labels.append((lbl_proj[2], lbl_proj[0], lbl_proj[1], car.vehicle))

        face_jobs.sort(key=lambda item: item[0], reverse=True)
        for _, pts_2d, tex in face_jobs:
            self._warp_quad(frame, pts_2d, tex)

        # Draw floating vehicle tags
        draw = ImageDraw.Draw(frame)
        for _, lx, ly, v in sorted(labels, key=lambda item: item[0], reverse=True):
            if 0 <= lx <= self.width and 0 <= ly <= self.height:
                text = f"{v.year} {v.make} {v.model}  (${v.estimated_price:,.0f})"
                tw = len(text) * 6 + 16
                x0, y0 = int(lx - tw / 2), int(ly - 12)
                draw.rounded_rectangle(
                    [x0, y0, x0 + tw, y0 + 24],
                    radius=6,
                    fill=(15, 18, 24, 215),
                    outline=(59, 130, 246, 255),
                )
                draw.text((lx, ly), text, fill=(241, 245, 249, 255), anchor="mm", font=self.font)

        hitboxes.sort(key=lambda item: item[0])
        return frame, [(box, v) for _, box, v in hitboxes]


class Garage3DWindow(ctk.CTkToplevel):
    """Native Python 3D walkable garage window inside CustomTkinter."""

    def __init__(
        self,
        master: ctk.CTkBaseClass,
        db: GarageDB,
        garage_id: int,
        image_service: Optional[ImageService] = None,
    ) -> None:
        super().__init__(master)
        self.title("Dream Garage — 3D Walk Mode")
        self.geometry("960x660")
        self.configure(fg_color="#0b0e14")
        self.transient(master)

        self.db = db
        self.garage_id = garage_id
        self.image_service = image_service
        self.renderer = Garage3DRenderer(920, 540)
        self.cars_3d: list[CarCube3D] = []
        self.bounds = (-12.0, 12.0, -14.0, 14.0)
        self.hitboxes: list[tuple[tuple[float, float, float, float], Vehicle]] = []
        self._photo_ref: Optional[ImageTk.PhotoImage] = None

        self._keys: set[str] = set()
        self._drag_last: Optional[tuple[int, int]] = None
        self._drag_moved = False
        self._running = True

        self._build_ui()
        self._load_cars()
        self._bind_controls()
        self._tick()

    def _build_ui(self) -> None:
        top = ctk.CTkFrame(self, fg_color="#171c26", height=48, corner_radius=0)
        top.pack(fill="x", side="top")
        top.pack_propagate(False)

        self.header_lbl = ctk.CTkLabel(
            top,
            text="3D GARAGE — WASD: Walk • Q/E or ←/→: Turn • Drag: Look • Wheel: Zoom • Click Car: Inspect",
            font=ctk.CTkFont(size=12, weight="bold"),
        )
        self.header_lbl.pack(side="left", padx=14)

        ctk.CTkButton(
            top, text="Reset View", width=96, fg_color="#334155", command=self._reset_view
        ).pack(side="right", padx=12, pady=8)

        self.canvas = ctk.CTkCanvas(
            self, width=920, height=540, bg="#0b0e14", highlightthickness=0
        )
        self.canvas.pack(fill="both", expand=True, padx=14, pady=(10, 6))

        self.info_lbl = ctk.CTkLabel(
            self,
            text="Click any 3D car cube to view specs, mods, and notes.",
            fg_color="#171c26",
            corner_radius=8,
            padx=12,
            pady=8,
            anchor="w",
            justify="left",
        )
        self.info_lbl.pack(fill="x", padx=14, pady=(0, 12))

    def _load_cars(self) -> None:
        vehicles = self.db.list_vehicles(self.garage_id)
        cols = max(2, min(4, len(vehicles) or 2))
        rows = max(1, math.ceil(max(len(vehicles), 1) / cols))
        width = max(16.0, cols * 5.6 + 4.0)
        depth = max(18.0, rows * 7.5 + 8.0)
        self.bounds = (-width / 2, width / 2, -depth / 2, depth / 2)

        self.cars_3d.clear()
        for idx, v in enumerate(vehicles):
            col = idx % cols
            row = idx // cols
            x = (col - (cols - 1) / 2.0) * 5.4
            z = -((rows - 1) / 2.0 - row) * 7.2 - 1.0
            accent = ROLE_COLORS.get(v.role, (59, 130, 246))
            textures = {
                "front": _load_face_tex(v.img_front, "FRONT", accent),
                "back": _load_face_tex(v.img_back, "BACK", accent),
                "top": _load_face_tex(v.img_top, "TOP", accent),
                "right": _load_face_tex(v.img_right, "RIGHT", accent),
                "left": _load_face_tex(v.img_left, "LEFT", accent),
            }
            profile = None
            for side_key in ("img_right", "img_left"):
                sp = getattr(v, side_key, "")
                if sp and sp.lower().endswith(".png") and Path(sp).exists():
                    profile = extract_side_profile(textures[side_key.replace("img_", "")])
                    break
            paint_rgb = accent
            for candidate_tex in (
                textures["front"],
                textures["right"],
                textures["left"],
            ):
                if candidate_tex.size[0] > 64:
                    paint_rgb = extract_paint_color(candidate_tex)
                    break
            self.cars_3d.append(
                CarCube3D(
                    vehicle=v,
                    center=(x, 0.72, z),
                    size=(2.05, 1.36, 4.4),
                    textures=textures,
                    profile=profile,
                    paint_rgb=paint_rgb,
                )
            )

        needs_ai = [
            v
            for v in vehicles
            if len({v.img_front, v.img_back, v.img_top, v.img_right, v.img_left} - {""}) < 3
            or not all(
                p and p.lower().endswith(".png") and Path(p).exists()
                for p in (v.img_front, v.img_back, v.img_right, v.img_left)
            )
        ]
        if needs_ai and self.image_service is not None:
            threading.Thread(
                target=self._fetch_missing_5_sides, args=(needs_ai,), daemon=True
            ).start()

    def _fetch_missing_5_sides(self, vehicles: list[Vehicle]) -> None:
        assert self.image_service is not None
        for v in vehicles:
            if not self._running:
                return
            title = f"{v.year} {v.make} {v.model}".strip()
            has_all_5 = (
                len({v.img_front, v.img_back, v.img_top, v.img_right, v.img_left} - {""}) >= 3
            )
            if has_all_5:
                paths = {
                    "img_front": v.img_front,
                    "img_back": v.img_back,
                    "img_top": v.img_top,
                    "img_right": v.img_right,
                    "img_left": v.img_left,
                }
            else:
                self.after(
                    0,
                    lambda t=title: self.info_lbl.configure(
                        text=f"Finding Front, Back, Top, Right, Left 3D photos for {t}..."
                    ),
                )
                car_query = " ".join(p for p in (str(v.year), v.make, v.model, v.trim) if p)
                paths = self.image_service.find_5_side_photos(
                    car_query, v.color, fallback_image=v.image_path
                )

            self.after(
                0,
                lambda t=title: self.info_lbl.configure(
                    text=f"AI cutting out backgrounds for {t} with rembg..."
                ),
            )
            for side_field in ("img_front", "img_back", "img_right", "img_left"):
                src = paths.get(side_field, "")
                if src and Path(src).exists() and not src.lower().endswith(".png"):
                    try:
                        with Image.open(src) as im:
                            cut = cutout_and_trim(im)
                        out_png = Path(src).with_suffix(".png")
                        cut.save(out_png, format="PNG")
                        paths[side_field] = str(out_png)
                    except Exception:
                        pass
            self.db.update_vehicle(
                v.id,
                year=v.year,
                make=v.make,
                model=v.model,
                trim=v.trim,
                color=v.color,
                role=v.role,
                estimated_price=v.estimated_price,
                notes=v.notes,
                mods=v.mods,
                image_path=v.image_path or paths.get("img_front", ""),
                **paths,
            )
            if self._running:
                self.after(0, self._reload_textures_only)

    def _reload_textures_only(self) -> None:
        if not self._running:
            return
        vehicles = {v.id: v for v in self.db.list_vehicles(self.garage_id)}
        for cube in self.cars_3d:
            v = vehicles.get(cube.vehicle.id)
            if not v:
                continue
            cube.vehicle = v
            accent = ROLE_COLORS.get(v.role, (59, 130, 246))
            cube.textures = {
                "front": _load_face_tex(v.img_front, "FRONT", accent),
                "back": _load_face_tex(v.img_back, "BACK", accent),
                "top": _load_face_tex(v.img_top, "TOP", accent),
                "right": _load_face_tex(v.img_right, "RIGHT", accent),
                "left": _load_face_tex(v.img_left, "LEFT", accent),
            }
            cube.profile = None
            for side_key in ("img_right", "img_left"):
                sp = getattr(v, side_key, "")
                if sp and sp.lower().endswith(".png") and Path(sp).exists():
                    cube.profile = extract_side_profile(
                        cube.textures[side_key.replace("img_", "")]
                    )
                    break
            for candidate_tex in (
                cube.textures["front"],
                cube.textures["right"],
                cube.textures["left"],
            ):
                if candidate_tex.size[0] > 64:
                    cube.paint_rgb = extract_paint_color(candidate_tex)
                    break
        self.info_lbl.configure(
            text="AI 3D car models ready! Click any car to inspect."
        )

    def _bind_controls(self) -> None:
        self.bind("<KeyPress>", lambda e: self._keys.add(e.keysym.lower()))
        self.bind("<KeyRelease>", lambda e: self._keys.discard(e.keysym.lower()))
        self.bind("<FocusOut>", lambda e: self._keys.clear())
        self.canvas.bind("<ButtonPress-1>", self._on_press)
        self.canvas.bind("<B1-Motion>", self._on_drag)
        self.canvas.bind("<ButtonRelease-1>", self._on_release)
        self.canvas.bind("<MouseWheel>", self._on_wheel)
        self.focus_force()

    def _reset_view(self) -> None:
        self.renderer.cam_pos = np.array([0.0, 1.65, 8.5], dtype=np.float64)
        self.renderer.yaw = 0.0
        self.renderer.pitch = -0.05

    def _on_wheel(self, event) -> None:
        step = 0.7 if event.delta > 0 else -0.7
        fwd = np.array([math.sin(self.renderer.yaw), 0.0, -math.cos(self.renderer.yaw)])
        self.renderer.cam_pos += fwd * step

    def _on_press(self, event) -> None:
        self.focus_force()
        self._drag_last = (event.x, event.y)
        self._drag_moved = False

    def _on_drag(self, event) -> None:
        if self._drag_last is None:
            return
        dx = event.x - self._drag_last[0]
        dy = event.y - self._drag_last[1]
        if abs(dx) > 2 or abs(dy) > 2:
            self._drag_moved = True
        self.renderer.yaw += dx * 0.005
        self.renderer.pitch = max(-1.1, min(1.1, self.renderer.pitch - dy * 0.005))
        self._drag_last = (event.x, event.y)

    def _on_release(self, event) -> None:
        if not self._drag_moved:
            for (x0, y0, x1, y1), v in self.hitboxes:
                if x0 <= event.x <= x1 and y0 <= event.y <= y1:
                    mods = f"  |  Mods: {v.mods.replace(chr(10), ', ')}" if v.mods else ""
                    notes = f"  |  {v.notes}" if v.notes else ""
                    self.info_lbl.configure(
                        text=f"{v.year} {v.make} {v.model} ({v.trim or v.role}) — "
                        f"${v.estimated_price:,.0f}{mods}{notes}"
                    )
                    break
        self._drag_last = None

    def _tick(self) -> None:
        if not self._running:
            return
        speed = 0.28 if ("shift_l" in self._keys or "shift_r" in self._keys) else 0.15
        turn_speed = 0.045
        fwd = np.array([math.sin(self.renderer.yaw), 0.0, -math.cos(self.renderer.yaw)])
        right = np.array([math.cos(self.renderer.yaw), 0.0, math.sin(self.renderer.yaw)])

        if "w" in self._keys or "up" in self._keys:
            self.renderer.cam_pos += fwd * speed
        if "s" in self._keys or "down" in self._keys:
            self.renderer.cam_pos -= fwd * speed
        if "d" in self._keys:
            self.renderer.cam_pos += right * speed
        if "a" in self._keys:
            self.renderer.cam_pos -= right * speed
        if "right" in self._keys or "e" in self._keys:
            self.renderer.yaw += turn_speed
        if "left" in self._keys or "q" in self._keys:
            self.renderer.yaw -= turn_speed

        min_x, max_x, min_z, max_z = self.bounds
        self.renderer.cam_pos[0] = max(min_x + 0.8, min(max_x - 0.8, self.renderer.cam_pos[0]))
        self.renderer.cam_pos[2] = max(min_z + 0.8, min(max_z - 0.8, self.renderer.cam_pos[2]))

        frame, self.hitboxes = self.renderer.render(self.cars_3d, self.bounds)
        self._photo_ref = ImageTk.PhotoImage(frame)
        self.canvas.delete("all")
        self.canvas.create_image(0, 0, anchor="nw", image=self._photo_ref)
        self.after(20, self._tick)

    def destroy(self) -> None:
        self._running = False
        super().destroy()
