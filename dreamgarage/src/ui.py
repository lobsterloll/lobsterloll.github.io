from __future__ import annotations

import threading
import tkinter as tk
from pathlib import Path
from tkinter import filedialog, messagebox
from typing import Callable, Optional

import customtkinter as ctk
from PIL import Image

from src.db import Garage, GarageDB, VIEW_COLUMNS, Vehicle
from src.garage_3d import Garage3DWindow
from src.image_service import (
    ImageCandidate,
    ImageService,
    ImageServiceError,
    SearchResult,
    build_query_key,
    load_env_settings,
    save_env_settings,
)

ROLE_OPTIONS = ["Daily", "Track", "Weekend", "Project", "Show"]
ROLE_COLORS = {
    "Daily": "#2563eb",
    "Track": "#dc2626",
    "Weekend": "#059669",
    "Project": "#d97706",
    "Show": "#7c3aed",
}

BG_ROOT = "#0f1218"
BG_PANEL = "#171c26"
BG_CARD = "#1b2230"
BORDER_SUBTLE = "#2b3548"
TEXT_MUTED = "#94a3b8"


def _fit_ctk_image(img: Image.Image, max_size: tuple[int, int]) -> ctk.CTkImage:
    rgba = img.convert("RGBA")
    w, h = rgba.size
    scale = min(max_size[0] / max(w, 1), max_size[1] / max(h, 1))
    fitted = (max(1, int(w * scale)), max(1, int(h * scale)))
    return ctk.CTkImage(light_image=rgba, dark_image=rgba, size=fitted)


def _load_ctk_image(path: str, size: tuple[int, int]) -> Optional[ctk.CTkImage]:
    if not path:
        return None
    file_path = Path(path)
    if not file_path.exists():
        return None
    try:
        with Image.open(file_path) as img:
            return _fit_ctk_image(img, size)
    except Exception:
        return None


class CandidatePickerModal(ctk.CTkToplevel):
    """Displays 3-4 candidate thumbnails for the user to pick and cache."""

    def __init__(
        self,
        master: ctk.CTkBaseClass,
        result: SearchResult,
        on_select: Callable[[ImageCandidate], None],
    ) -> None:
        super().__init__(master)
        self.title("Select Vehicle Photo")
        self.geometry("760x560")
        self.configure(fg_color=BG_ROOT)
        self.transient(master)
        self.grab_set()

        self._on_select = on_select
        self._thumb_refs: list[ctk.CTkImage] = []

        if result.notice:
            notice = ctk.CTkLabel(
                self,
                text=result.notice,
                text_color="#cbd5e1",
                fg_color=BG_PANEL,
                corner_radius=8,
                padx=12,
                pady=8,
                wraplength=700,
                justify="left",
            )
            notice.pack(fill="x", padx=16, pady=(14, 8))

        grid = ctk.CTkFrame(self, fg_color="transparent")
        grid.pack(fill="both", expand=True, padx=16, pady=8)
        grid.grid_columnconfigure((0, 1), weight=1)

        for idx, cand in enumerate(result.candidates[:4]):
            row, col = divmod(idx, 2)
            card = ctk.CTkFrame(
                grid,
                fg_color=BG_CARD,
                border_width=1,
                border_color=BORDER_SUBTLE,
                corner_radius=10,
            )
            card.grid(row=row, column=col, padx=8, pady=8, sticky="nsew")

            if cand.pil_image is not None:
                thumb = _fit_ctk_image(cand.pil_image, (320, 175))
                self._thumb_refs.append(thumb)
                img_label = ctk.CTkLabel(
                    card, image=thumb, text="", width=320, height=175, fg_color=BG_ROOT, corner_radius=8
                )
            else:
                img_label = ctk.CTkLabel(card, text="No Preview", width=320, height=175)
            img_label.pack(padx=10, pady=(10, 6))

            title_lbl = ctk.CTkLabel(
                card,
                text=cand.title[:48],
                font=ctk.CTkFont(size=12, weight="bold"),
                text_color="#f1f5f9",
            )
            title_lbl.pack(padx=10, pady=(0, 6))

            btn = ctk.CTkButton(
                card,
                text="Use This Photo",
                height=30,
                command=lambda c=cand: self._choose(c),
            )
            btn.pack(padx=10, pady=(0, 10), fill="x")

    def _choose(self, candidate: ImageCandidate) -> None:
        self.destroy()
        self._on_select(candidate)


class SettingsModal(ctk.CTkToplevel):
    """Local .env API key configuration modal (never hardcodes secrets)."""

    def __init__(self, master: ctk.CTkBaseClass, env_path: Path) -> None:
        super().__init__(master)
        self.title("Image Search Settings (.env)")
        self.geometry("500x430")
        self.configure(fg_color=BG_ROOT)
        self.transient(master)
        self.grab_set()

        self.env_path = env_path
        current = load_env_settings(env_path)

        ctk.CTkLabel(
            self,
            text="Image Search API Configuration",
            font=ctk.CTkFont(size=16, weight="bold"),
        ).pack(anchor="w", padx=20, pady=(18, 4))

        ctk.CTkLabel(
            self,
            text="Keys are saved locally to .env. Leave blank to use offline preview mode.",
            text_color=TEXT_MUTED,
            font=ctk.CTkFont(size=12),
        ).pack(anchor="w", padx=20, pady=(0, 12))

        form = ctk.CTkFrame(self, fg_color=BG_PANEL, corner_radius=10)
        form.pack(fill="both", expand=True, padx=20, pady=(0, 14))

        ctk.CTkLabel(form, text="Provider").pack(anchor="w", padx=14, pady=(12, 2))
        self.provider_var = ctk.StringVar(
            value=current.get("IMAGE_SEARCH_PROVIDER", "auto")
        )
        ctk.CTkOptionMenu(
            form,
            values=["auto", "duckduckgo", "wikimedia", "serper", "google", "pexels", "mock"],
            variable=self.provider_var,
        ).pack(fill="x", padx=14, pady=(0, 10))

        self.entries: dict[str, ctk.CTkEntry] = {}
        fields = [
            ("SERPER_API_KEY", "Serper.dev API Key"),
            ("GOOGLE_API_KEY", "Google Custom Search API Key"),
            ("GOOGLE_CSE_ID", "Google CSE ID (cx)"),
            ("PEXELS_API_KEY", "Pexels API Key"),
        ]
        for key, label in fields:
            ctk.CTkLabel(form, text=label).pack(anchor="w", padx=14, pady=(4, 2))
            entry = ctk.CTkEntry(form, show="*" if "KEY" in key else "")
            entry.insert(0, current.get(key, ""))
            entry.pack(fill="x", padx=14, pady=(0, 6))
            self.entries[key] = entry

        btn_row = ctk.CTkFrame(self, fg_color="transparent")
        btn_row.pack(fill="x", padx=20, pady=(0, 16))
        ctk.CTkButton(
            btn_row, text="Cancel", fg_color="#334155", command=self.destroy
        ).pack(side="right", padx=(8, 0))
        ctk.CTkButton(btn_row, text="Save to .env", command=self._save).pack(
            side="right"
        )

    def _save(self) -> None:
        payload = {"IMAGE_SEARCH_PROVIDER": self.provider_var.get()}
        for key, entry in self.entries.items():
            payload[key] = entry.get().strip()
        save_env_settings(payload, self.env_path)
        messagebox.showinfo("Settings Saved", "Configuration saved to .env.", parent=self)
        self.destroy()


class VehicleModal(ctk.CTkToplevel):
    """Add or edit a vehicle, including Car + Color image finder and photo upload."""

    def __init__(
        self,
        master: ctk.CTkBaseClass,
        image_service: ImageService,
        on_save: Callable[[dict], None],
        vehicle: Optional[Vehicle] = None,
    ) -> None:
        super().__init__(master)
        self.title("Edit Vehicle" if vehicle else "Add Vehicle")
        self.geometry("720x680")
        self.configure(fg_color=BG_ROOT)
        self.transient(master)
        self.grab_set()

        self.image_service = image_service
        self.on_save = on_save
        self.image_path = vehicle.image_path if vehicle else ""
        self.view_paths: dict[str, str] = {
            col: getattr(vehicle, col, "") if vehicle else "" for col in VIEW_COLUMNS
        }
        self._preview_ref: Optional[ctk.CTkImage] = None

        scroll = ctk.CTkScrollableFrame(self, fg_color="transparent")
        scroll.pack(fill="both", expand=True, padx=16, pady=(12, 8))
        scroll.grid_columnconfigure((0, 1), weight=1)

        # Row 0: Year, Make
        self.year_entry = self._add_field(scroll, "Year *", 0, 0, str(vehicle.year) if vehicle else "2024")
        self.make_entry = self._add_field(scroll, "Make *", 0, 1, vehicle.make if vehicle else "")

        # Row 1: Model, Trim
        self.model_entry = self._add_field(scroll, "Model *", 1, 0, vehicle.model if vehicle else "")
        self.trim_entry = self._add_field(scroll, "Trim", 1, 1, vehicle.trim if vehicle else "")

        # Row 2: Color, Role
        self.color_entry = self._add_field(scroll, "Color", 2, 0, vehicle.color if vehicle else "")
        role_box = ctk.CTkFrame(scroll, fg_color="transparent")
        role_box.grid(row=2, column=1, padx=6, pady=6, sticky="ew")
        ctk.CTkLabel(role_box, text="Role Tag").pack(anchor="w")
        self.role_var = ctk.StringVar(value=vehicle.role if vehicle else "Weekend")
        ctk.CTkOptionMenu(role_box, values=ROLE_OPTIONS, variable=self.role_var).pack(
            fill="x", pady=(2, 0)
        )

        # Row 3: Estimated Price
        price_val = f"{int(vehicle.estimated_price)}" if vehicle and vehicle.estimated_price else ""
        self.price_entry = self._add_field(scroll, "Estimated Price (USD)", 3, 0, price_val)

        # Row 4: Photo Finder & Attachment
        photo_frame = ctk.CTkFrame(
            scroll,
            fg_color=BG_PANEL,
            border_width=1,
            border_color=BORDER_SUBTLE,
            corner_radius=10,
        )
        photo_frame.grid(row=4, column=0, columnspan=2, padx=6, pady=10, sticky="ew")
        photo_frame.grid_columnconfigure(1, weight=1)

        self.preview_label = ctk.CTkLabel(
            photo_frame,
            text="No Photo",
            width=220,
            height=130,
            fg_color=BG_ROOT,
            corner_radius=8,
        )
        self.preview_label.grid(row=0, column=0, rowspan=3, padx=12, pady=12)

        btn_strip = ctk.CTkFrame(photo_frame, fg_color="transparent")
        btn_strip.grid(row=0, column=1, padx=(0, 12), pady=(12, 4), sticky="ew")
        ctk.CTkButton(
            btn_strip,
            text="Find Car + Color Photo",
            command=lambda: self._start_find(force_refresh=False),
        ).pack(side="left", padx=(0, 6))
        ctk.CTkButton(
            btn_strip,
            text="Refresh",
            width=76,
            fg_color="#334155",
            command=lambda: self._start_find(force_refresh=True),
        ).pack(side="left", padx=(0, 6))
        ctk.CTkButton(
            btn_strip,
            text="Local File",
            width=82,
            fg_color="#334155",
            command=self._upload_local,
        ).pack(side="left", padx=(0, 6))
        ctk.CTkButton(
            btn_strip,
            text="5-Side 3D",
            width=82,
            fg_color="#059669",
            command=self._find_5_sides,
        ).pack(side="left")

        url_strip = ctk.CTkFrame(photo_frame, fg_color="transparent")
        url_strip.grid(row=1, column=1, padx=(0, 12), pady=4, sticky="ew")
        self.url_entry = ctk.CTkEntry(url_strip, placeholder_text="Or paste image URL (https://...)")
        self.url_entry.pack(side="left", fill="x", expand=True, padx=(0, 6))
        ctk.CTkButton(
            url_strip, text="Fetch URL", width=88, fg_color="#334155", command=self._fetch_url
        ).pack(side="left")

        self.cutout_var = ctk.BooleanVar(value=False)
        ctk.CTkCheckBox(
            photo_frame,
            text="Cut out background (optional, requires rembg)",
            variable=self.cutout_var,
            font=ctk.CTkFont(size=12),
        ).grid(row=2, column=1, padx=(0, 12), pady=(2, 2), sticky="w")

        self.photo_status = ctk.CTkLabel(
            photo_frame,
            text="Tip: Enter Year/Make/Model + Color, then click Find Car + Color Photo.",
            text_color=TEXT_MUTED,
            font=ctk.CTkFont(size=12),
            wraplength=420,
            justify="left",
        )
        self.photo_status.grid(row=3, column=1, padx=(0, 12), pady=(2, 12), sticky="w")

        # Row 5: Mods
        mods_box = ctk.CTkFrame(scroll, fg_color="transparent")
        mods_box.grid(row=5, column=0, columnspan=2, padx=6, pady=6, sticky="ew")
        ctk.CTkLabel(mods_box, text="Mod List (one per line or comma-separated)").pack(anchor="w")
        self.mods_text = ctk.CTkTextbox(mods_box, height=78)
        self.mods_text.pack(fill="x", pady=(2, 0))
        if vehicle and vehicle.mods:
            self.mods_text.insert("1.0", vehicle.mods)

        # Row 6: Notes
        notes_box = ctk.CTkFrame(scroll, fg_color="transparent")
        notes_box.grid(row=6, column=0, columnspan=2, padx=6, pady=6, sticky="ew")
        ctk.CTkLabel(notes_box, text="Notes").pack(anchor="w")
        self.notes_text = ctk.CTkTextbox(notes_box, height=70)
        self.notes_text.pack(fill="x", pady=(2, 0))
        if vehicle and vehicle.notes:
            self.notes_text.insert("1.0", vehicle.notes)

        footer = ctk.CTkFrame(self, fg_color="transparent")
        footer.pack(fill="x", padx=20, pady=(4, 14))
        ctk.CTkButton(
            footer, text="Cancel", fg_color="#334155", command=self.destroy
        ).pack(side="right", padx=(8, 0))
        ctk.CTkButton(footer, text="Save Vehicle", command=self._submit).pack(side="right")

        self._refresh_preview()

    def _add_field(
        self, parent: ctk.CTkBaseClass, label: str, row: int, col: int, initial: str
    ) -> ctk.CTkEntry:
        box = ctk.CTkFrame(parent, fg_color="transparent")
        box.grid(row=row, column=col, padx=6, pady=6, sticky="ew")
        ctk.CTkLabel(box, text=label).pack(anchor="w")
        entry = ctk.CTkEntry(box)
        if initial:
            entry.insert(0, initial)
        entry.pack(fill="x", pady=(2, 0))
        return entry

    def _car_query_text(self) -> str:
        parts = [
            self.year_entry.get().strip(),
            self.make_entry.get().strip(),
            self.model_entry.get().strip(),
            self.trim_entry.get().strip(),
        ]
        return " ".join(p for p in parts if p)

    def _refresh_preview(self) -> None:
        img = _load_ctk_image(self.image_path, (220, 130))
        if img:
            self._preview_ref = img
            self.preview_label.configure(image=img, text="")
        else:
            self._preview_ref = None
            self.preview_label.configure(image=None, text="No Photo")

    def _start_find(self, force_refresh: bool) -> None:
        car_query = self._car_query_text()
        color = self.color_entry.get().strip()
        if not car_query:
            self.photo_status.configure(
                text="Enter at least Make/Model before searching.", text_color="#f87171"
            )
            return

        self.photo_status.configure(text="Searching for candidates...", text_color="#93c5fd")

        def worker() -> None:
            try:
                result = self.image_service.find_candidates(
                    car_query, color, limit=4, force_refresh=force_refresh
                )
                self.after(0, lambda res=result: self._handle_search_result(res, car_query, color))
            except Exception as exc:
                msg = str(exc)
                self.after(0, lambda m=msg: self.photo_status.configure(text=m, text_color="#f87171"))

        threading.Thread(target=worker, daemon=True).start()

    def _handle_search_result(
        self, result: SearchResult, car_query: str, color: str
    ) -> None:
        query_key = build_query_key(car_query, color)
        if result.from_cache and result.cached_path:
            if self.cutout_var.get() and not result.cached_path.lower().endswith(".png"):
                self._run_cutout(result.cached_path, query_key)
                return
            self.image_path = result.cached_path
            self._refresh_preview()
            self.photo_status.configure(
                text="Loaded cached image for this car + color. Click Refresh to pick another.",
                text_color="#4ade80",
            )
            return

        self.photo_status.configure(text=result.notice or "Choose a candidate.", text_color=TEXT_MUTED)
        CandidatePickerModal(
            self,
            result,
            on_select=lambda cand: self._cache_selected_candidate(cand, query_key),
        )

    def _run_cutout(self, src_path: str, query_key: str) -> None:
        self.photo_status.configure(text="Removing background with rembg...", text_color="#93c5fd")

        def worker() -> None:
            try:
                path = self.image_service.cutout_existing_image(src_path, query_key=query_key)
                self.after(0, lambda p=path: self._set_cached_image(p, "Background removed & cached."))
            except Exception as exc:
                msg = str(exc)
                self.after(0, lambda m=msg: self.photo_status.configure(text=m, text_color="#f87171"))

        threading.Thread(target=worker, daemon=True).start()

    def _cache_selected_candidate(self, candidate: ImageCandidate, query_key: str) -> None:
        self.photo_status.configure(text="Downloading & caching image...", text_color="#93c5fd")

        def worker() -> None:
            try:
                path = self.image_service.cache_candidate(
                    candidate, query_key, cutout=self.cutout_var.get()
                )
                self.after(0, lambda p=path: self._set_cached_image(p, "Image cached locally."))
            except Exception as exc:
                msg = str(exc)
                self.after(0, lambda m=msg: self.photo_status.configure(text=m, text_color="#f87171"))

        threading.Thread(target=worker, daemon=True).start()

    def _upload_local(self) -> None:
        selected = filedialog.askopenfilename(
            parent=self,
            title="Select Vehicle Image",
            filetypes=[("Images", "*.png *.jpg *.jpeg *.webp *.bmp")],
        )
        if not selected:
            return
        query_key = build_query_key(self._car_query_text(), self.color_entry.get().strip())
        cutout = self.cutout_var.get()
        if cutout:
            self.photo_status.configure(text="Removing background with rembg...", text_color="#93c5fd")

        def worker() -> None:
            try:
                path = self.image_service.cache_from_local_file(
                    selected, query_key=query_key if query_key else "", cutout=cutout
                )
                self.after(0, lambda p=path: self._set_cached_image(p, "Local image cached."))
            except Exception as exc:
                msg = str(exc)
                self.after(0, lambda m=msg: self.photo_status.configure(text=m, text_color="#f87171"))

        threading.Thread(target=worker, daemon=True).start()

    def _fetch_url(self) -> None:
        url = self.url_entry.get().strip()
        if not url:
            self.photo_status.configure(text="Paste an image URL first.", text_color="#f87171")
            return
        self.photo_status.configure(text="Downloading image from URL...", text_color="#93c5fd")
        query_key = build_query_key(self._car_query_text(), self.color_entry.get().strip())
        cutout = self.cutout_var.get()

        def worker() -> None:
            try:
                path = self.image_service.cache_from_url(
                    url, query_key=query_key if query_key else "", cutout=cutout
                )
                self.after(0, lambda p=path: self._set_cached_image(p, "URL image downloaded & cached."))
            except Exception as exc:
                msg = str(exc)
                self.after(0, lambda m=msg: self.photo_status.configure(text=m, text_color="#f87171"))

        threading.Thread(target=worker, daemon=True).start()

    def _set_cached_image(self, path: str, msg: str) -> None:
        self.image_path = path
        self._refresh_preview()
        self.photo_status.configure(text=msg, text_color="#4ade80")

    def _find_5_sides(self) -> None:
        car_query = self._car_query_text()
        color = self.color_entry.get().strip()
        if not car_query:
            self.photo_status.configure(
                text="Enter at least Make/Model before searching 5-side 3D views.",
                text_color="#f87171",
            )
            return
        self.photo_status.configure(
            text="Finding Front, Back, Top, Right, Left 3D photos...", text_color="#93c5fd"
        )

        def worker() -> None:
            try:
                paths = self.image_service.find_5_side_photos(
                    car_query, color, fallback_image=self.image_path
                )
                self.after(0, lambda p=paths: self._apply_5_sides(p))
            except Exception as exc:
                msg = str(exc)
                self.after(0, lambda m=msg: self.photo_status.configure(text=m, text_color="#f87171"))

        threading.Thread(target=worker, daemon=True).start()

    def _apply_5_sides(self, paths: dict[str, str]) -> None:
        self.view_paths.update(paths)
        if not self.image_path and paths.get("img_front"):
            self.image_path = paths["img_front"]
            self._refresh_preview()
        found = sum(1 for v in self.view_paths.values() if v)
        self.photo_status.configure(
            text=f"3D Cube ready ({found}/5 sides cached). Save Vehicle and open 3D Garage!",
            text_color="#4ade80",
        )

    def _submit(self) -> None:
        make = self.make_entry.get().strip()
        model = self.model_entry.get().strip()
        if not make or not model:
            messagebox.showerror("Missing Fields", "Make and Model are required.", parent=self)
            return

        try:
            year = int(self.year_entry.get().strip())
        except ValueError:
            messagebox.showerror("Invalid Year", "Year must be a number (e.g., 2024).", parent=self)
            return

        raw_price = self.price_entry.get().strip().replace(",", "").replace("$", "")
        try:
            price = float(raw_price) if raw_price else 0.0
        except ValueError:
            messagebox.showerror("Invalid Price", "Estimated Price must be a number.", parent=self)
            return

        payload = {
            "year": year,
            "make": make,
            "model": model,
            "trim": self.trim_entry.get().strip(),
            "color": self.color_entry.get().strip(),
            "role": self.role_var.get(),
            "estimated_price": price,
            "mods": self.mods_text.get("1.0", "end").strip(),
            "notes": self.notes_text.get("1.0", "end").strip(),
            "image_path": self.image_path,
            **self.view_paths,
        }
        self.destroy()
        self.on_save(payload)


class DreamGarageApp(ctk.CTk):
    """Main local-first Dream Garage desktop window."""

    def __init__(
        self,
        db_path: str | Path = "dreamgarage.db",
        cache_dir: str | Path = "cache/images",
        env_path: str | Path = ".env",
    ) -> None:
        super().__init__()
        ctk.set_appearance_mode("dark")
        ctk.set_default_color_theme("blue")

        self.title("Dream Garage")
        self.geometry("1180x760")
        self.minsize(900, 600)
        self.configure(fg_color=BG_ROOT)

        self.db = GarageDB(db_path)
        self.image_service = ImageService(self.db, cache_dir=cache_dir, env_path=env_path)
        self.env_path = Path(env_path)

        self.garages: list[Garage] = []
        self.active_garage: Garage = self.db.ensure_default_garage()
        self._card_images: list[ctk.CTkImage] = []

        self._build_topbar()
        self._build_grid_area()
        self.refresh_all()

    def _build_topbar(self) -> None:
        bar = ctk.CTkFrame(self, fg_color=BG_PANEL, corner_radius=0, height=68)
        bar.pack(fill="x", side="top")
        bar.pack_propagate(False)

        left = ctk.CTkFrame(bar, fg_color="transparent")
        left.pack(side="left", padx=16, pady=12)

        ctk.CTkLabel(
            left,
            text="DREAM GARAGE",
            font=ctk.CTkFont(size=18, weight="bold"),
            text_color="#f8fafc",
        ).pack(side="left", padx=(0, 18))

        self.garage_var = ctk.StringVar(value=self.active_garage.name)
        self.garage_menu = ctk.CTkOptionMenu(
            left,
            values=[self.active_garage.name],
            variable=self.garage_var,
            width=190,
            command=self._on_select_garage,
        )
        self.garage_menu.pack(side="left", padx=(0, 6))

        ctk.CTkButton(
            left, text="+ Garage", width=86, fg_color="#334155", command=self._new_garage
        ).pack(side="left", padx=(0, 6))

        self.del_garage_btn = ctk.CTkButton(
            left,
            text="Delete Garage",
            width=105,
            fg_color="#3f1d24",
            hover_color="#7f1d1d",
            command=self._delete_garage,
        )
        self.del_garage_btn.pack(side="left")

        right = ctk.CTkFrame(bar, fg_color="transparent")
        right.pack(side="right", padx=16, pady=12)

        self.stats_label = ctk.CTkLabel(
            right,
            text="0 Cars  •  $0",
            font=ctk.CTkFont(size=13, weight="bold"),
            text_color="#cbd5e1",
            fg_color=BG_CARD,
            corner_radius=8,
            padx=12,
            pady=6,
        )
        self.stats_label.pack(side="left", padx=(0, 12))

        ctk.CTkButton(
            right,
            text="Walk 3D Garage",
            width=130,
            fg_color="#059669",
            hover_color="#047857",
            command=lambda: Garage3DWindow(
                self, self.db, self.active_garage.id, image_service=self.image_service
            ),
        ).pack(side="left", padx=(0, 8))

        ctk.CTkButton(
            right, text="+ Add Vehicle", width=120, command=self._add_vehicle
        ).pack(side="left", padx=(0, 8))

        ctk.CTkButton(
            right,
            text="Settings",
            width=84,
            fg_color="#334155",
            command=lambda: SettingsModal(self, self.env_path),
        ).pack(side="left")

    def _build_grid_area(self) -> None:
        self.grid_scroll = ctk.CTkScrollableFrame(self, fg_color="transparent")
        self.grid_scroll.pack(fill="both", expand=True, padx=16, pady=14)
        self.grid_scroll.grid_columnconfigure((0, 1, 2), weight=1, uniform="col")

    def refresh_all(self) -> None:
        self.garages = self.db.list_garages()
        if not self.garages:
            self.active_garage = self.db.ensure_default_garage()
            self.garages = [self.active_garage]
        elif all(g.id != self.active_garage.id for g in self.garages):
            self.active_garage = self.garages[0]

        names = [g.name for g in self.garages]
        self.garage_menu.configure(values=names)
        self.garage_var.set(self.active_garage.name)
        self.del_garage_btn.configure(state="normal" if len(self.garages) > 1 else "disabled")

        stats = self.db.get_garage_stats(self.active_garage.id)
        self.stats_label.configure(
            text=f"{stats['car_count']} Cars  •  ${stats['total_value']:,.0f}"
        )
        self._render_vehicles()

    def _render_vehicles(self) -> None:
        for child in self.grid_scroll.winfo_children():
            child.destroy()
        self._card_images.clear()

        vehicles = self.db.list_vehicles(self.active_garage.id)
        if not vehicles:
            empty = ctk.CTkFrame(self.grid_scroll, fg_color=BG_PANEL, corner_radius=12)
            empty.grid(row=0, column=0, columnspan=3, pady=60, padx=40, sticky="ew")
            ctk.CTkLabel(
                empty,
                text=f"'{self.active_garage.name}' is empty.",
                font=ctk.CTkFont(size=16, weight="bold"),
            ).pack(pady=(28, 6))
            ctk.CTkLabel(
                empty,
                text="Add your first car to start building your dream garage.",
                text_color=TEXT_MUTED,
            ).pack(pady=(0, 16))
            ctk.CTkButton(empty, text="+ Add Vehicle", command=self._add_vehicle).pack(
                pady=(0, 28)
            )
            return

        for idx, vehicle in enumerate(vehicles):
            row, col = divmod(idx, 3)
            self._build_vehicle_card(vehicle, row, col)

    def _build_vehicle_card(self, vehicle: Vehicle, row: int, col: int) -> None:
        card = ctk.CTkFrame(
            self.grid_scroll,
            fg_color=BG_CARD,
            border_width=1,
            border_color=BORDER_SUBTLE,
            corner_radius=12,
        )
        card.grid(row=row, column=col, padx=8, pady=8, sticky="nsew")

        img = _load_ctk_image(vehicle.image_path, (330, 175))
        if img:
            self._card_images.append(img)
            ctk.CTkLabel(
                card, image=img, text="", width=330, height=175, fg_color=BG_ROOT, corner_radius=8
            ).pack(padx=10, pady=(10, 8))
        else:
            ctk.CTkLabel(
                card,
                text="No Photo Yet",
                height=175,
                fg_color=BG_ROOT,
                text_color=TEXT_MUTED,
                corner_radius=8,
            ).pack(fill="x", padx=10, pady=(10, 8))

        header = ctk.CTkFrame(card, fg_color="transparent")
        header.pack(fill="x", padx=12)

        badge_color = ROLE_COLORS.get(vehicle.role, "#475569")
        ctk.CTkLabel(
            header,
            text=vehicle.role.upper(),
            font=ctk.CTkFont(size=10, weight="bold"),
            fg_color=badge_color,
            text_color="#ffffff",
            corner_radius=6,
            padx=8,
            pady=2,
        ).pack(side="left")

        ctk.CTkLabel(
            header,
            text=f"${vehicle.estimated_price:,.0f}",
            font=ctk.CTkFont(size=13, weight="bold"),
            text_color="#4ade80",
        ).pack(side="right")

        title = f"{vehicle.year} {vehicle.make} {vehicle.model}"
        ctk.CTkLabel(
            card,
            text=title,
            font=ctk.CTkFont(size=15, weight="bold"),
            anchor="w",
        ).pack(fill="x", padx=12, pady=(6, 0))

        sub_parts = [p for p in (vehicle.trim, vehicle.color) if p]
        if sub_parts:
            ctk.CTkLabel(
                card,
                text=" • ".join(sub_parts),
                text_color=TEXT_MUTED,
                font=ctk.CTkFont(size=12),
                anchor="w",
            ).pack(fill="x", padx=12, pady=(0, 4))

        if vehicle.mods:
            mods_preview = "Mods: " + vehicle.mods.replace("\n", ", ")
            if len(mods_preview) > 72:
                mods_preview = mods_preview[:69] + "..."
            ctk.CTkLabel(
                card,
                text=mods_preview,
                text_color="#cbd5e1",
                font=ctk.CTkFont(size=11),
                anchor="w",
                wraplength=310,
                justify="left",
            ).pack(fill="x", padx=12, pady=(2, 0))

        if vehicle.notes:
            notes_preview = vehicle.notes.replace("\n", " ")
            if len(notes_preview) > 72:
                notes_preview = notes_preview[:69] + "..."
            ctk.CTkLabel(
                card,
                text=notes_preview,
                text_color=TEXT_MUTED,
                font=ctk.CTkFont(size=11),
                anchor="w",
                wraplength=310,
                justify="left",
            ).pack(fill="x", padx=12, pady=(2, 0))

        actions = ctk.CTkFrame(card, fg_color="transparent")
        actions.pack(fill="x", padx=12, pady=(10, 12))
        ctk.CTkButton(
            actions,
            text="Edit / Photo",
            height=28,
            fg_color="#334155",
            command=lambda v=vehicle: self._edit_vehicle(v),
        ).pack(side="left", fill="x", expand=True, padx=(0, 6))
        ctk.CTkButton(
            actions,
            text="Delete",
            height=28,
            width=74,
            fg_color="#3f1d24",
            hover_color="#7f1d1d",
            command=lambda v=vehicle: self._delete_vehicle(v),
        ).pack(side="left")

    def _on_select_garage(self, name: str) -> None:
        for g in self.garages:
            if g.name == name:
                self.active_garage = g
                self.refresh_all()
                return

    def _new_garage(self) -> None:
        dialog = ctk.CTkInputDialog(text="New garage name:", title="Create Garage")
        name = dialog.get_input()
        if not name or not name.strip():
            return
        try:
            self.active_garage = self.db.create_garage(name.strip())
            self.refresh_all()
        except Exception as exc:
            messagebox.showerror("Error", f"Could not create garage: {exc}", parent=self)

    def _delete_garage(self) -> None:
        if len(self.garages) <= 1:
            return
        ok = messagebox.askyesno(
            "Delete Garage",
            f"Delete '{self.active_garage.name}' and all its vehicles?",
            parent=self,
        )
        if not ok:
            return
        self.db.delete_garage(self.active_garage.id)
        self.refresh_all()

    def _add_vehicle(self) -> None:
        def save_new(data: dict) -> None:
            self.db.add_vehicle(garage_id=self.active_garage.id, **data)
            self.refresh_all()

        VehicleModal(self, self.image_service, on_save=save_new)

    def _edit_vehicle(self, vehicle: Vehicle) -> None:
        def save_edit(data: dict) -> None:
            self.db.update_vehicle(vehicle_id=vehicle.id, **data)
            self.refresh_all()

        VehicleModal(self, self.image_service, on_save=save_edit, vehicle=vehicle)

    def _delete_vehicle(self, vehicle: Vehicle) -> None:
        ok = messagebox.askyesno(
            "Delete Vehicle",
            f"Remove {vehicle.year} {vehicle.make} {vehicle.model}?",
            parent=self,
        )
        if not ok:
            return
        self.db.delete_vehicle(vehicle.id)
        self.refresh_all()
