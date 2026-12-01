from __future__ import annotations

from pathlib import Path
from PIL import Image
import pytest

from src.db import GarageDB
from src.image_service import (
    ImageService,
    ImageServiceError,
    build_query_key,
    load_env_settings,
    save_env_settings,
)
from src.ui import DreamGarageApp


def test_garage_and_vehicle_crud(tmp_path: Path) -> None:
    db = GarageDB(tmp_path / "test.db")
    default_g = db.ensure_default_garage()
    assert default_g.name == "My Dream Garage"

    track_g = db.create_garage("Track Toys")
    assert len(db.list_garages()) == 2

    car = db.add_vehicle(
        garage_id=track_g.id,
        year=2024,
        make="Porsche",
        model="911 GT3",
        trim="RS",
        color="Guards Red",
        role="Track",
        estimated_price=285000,
        notes="Bucket seats",
        mods="Roll cage\nExhaust",
    )
    assert car.make == "Porsche"
    stats = db.get_garage_stats(track_g.id)
    assert stats == {"car_count": 1, "total_value": 285000.0}

    db.update_vehicle(
        car.id,
        year=2024,
        make="Porsche",
        model="911 GT3",
        trim="Touring",
        color="Guards Red",
        role="Weekend",
        estimated_price=240000,
    )
    updated = db.get_vehicle(car.id)
    assert updated is not None
    assert updated.trim == "Touring"
    assert updated.role == "Weekend"

    db.delete_vehicle(car.id)
    assert db.get_garage_stats(track_g.id) == {"car_count": 0, "total_value": 0.0}


def test_image_finder_mock_and_cache_reuse(tmp_path: Path) -> None:
    db = GarageDB(tmp_path / "test.db")
    env_path = tmp_path / ".env"
    save_env_settings({"IMAGE_SEARCH_PROVIDER": "mock"}, env_path)
    cache_dir = tmp_path / "cache" / "images"
    svc = ImageService(db, cache_dir=cache_dir, env_path=env_path)

    res = svc.find_candidates("2024 Porsche 911 GT3", "Guards Red", limit=4)
    assert res.provider == "mock"
    assert len(res.candidates) == 4
    assert not res.from_cache

    key = build_query_key("2024 Porsche 911 GT3", "Guards Red")
    # Simulate a live candidate by giving it a non-mock source and PIL image
    res.candidates[0].source = "wikimedia"
    saved_path = svc.cache_candidate(res.candidates[0], key)
    assert Path(saved_path).exists()

    # Future lookup for same car + color reuses cached image
    cached_res = svc.find_candidates("2024 Porsche 911 GT3", "Guards Red", limit=4)
    assert cached_res.from_cache
    assert cached_res.cached_path == saved_path


def test_local_file_and_broken_url_handling(tmp_path: Path) -> None:
    db = GarageDB(tmp_path / "test.db")
    svc = ImageService(db, cache_dir=tmp_path / "cache", env_path=tmp_path / ".env")

    sample = tmp_path / "sample.png"
    Image.new("RGB", (100, 60), (200, 20, 20)).save(sample)
    cached = svc.cache_from_local_file(sample, query_key="test car")
    assert Path(cached).exists()

    with pytest.raises(ImageServiceError):
        svc.cache_from_url("not-a-valid-url")

    with pytest.raises(ImageServiceError):
        svc.cache_from_local_file(tmp_path / "does-not-exist.png")


def test_env_settings_roundtrip(tmp_path: Path) -> None:
    env_path = tmp_path / ".env"
    save_env_settings(
        {"IMAGE_SEARCH_PROVIDER": "pexels", "PEXELS_API_KEY": "demo-key"},
        env_path,
    )
    loaded = load_env_settings(env_path)
    assert loaded["IMAGE_SEARCH_PROVIDER"] == "pexels"
    assert loaded["PEXELS_API_KEY"] == "demo-key"


def test_app_startup_smoke(tmp_path: Path) -> None:
    app = DreamGarageApp(
        db_path=tmp_path / "smoke.db",
        cache_dir=tmp_path / "cache",
        env_path=tmp_path / ".env",
    )
    app.update_idletasks()
    assert app.active_garage.name == "My Dream Garage"
    app.destroy()


def test_3d_garage_native_renderer_and_window(tmp_path: Path) -> None:
    from src.garage_3d import CarCube3D, Garage3DRenderer, Garage3DWindow

    db = GarageDB(tmp_path / "g3d.db")
    g = db.ensure_default_garage()
    cache_dir = tmp_path / "cache" / "images"
    cache_dir.mkdir(parents=True, exist_ok=True)
    front_img = cache_dir / "front.jpg"
    Image.new("RGB", (64, 64), (30, 120, 220)).save(front_img)

    v = db.add_vehicle(
        garage_id=g.id,
        year=2025,
        make="Hyundai",
        model="Ioniq 6 N",
        color="Performance Blue",
        image_path=str(front_img),
        img_front=str(front_img),
    )

    renderer = Garage3DRenderer(320, 200)
    tex = Image.new("RGBA", (64, 64), (30, 120, 220, 255))
    cube = CarCube3D(
        vehicle=v,
        center=(0.0, 0.72, -1.0),
        size=(2.05, 1.36, 4.4),
        textures={"front": tex, "back": tex, "top": tex, "right": tex, "left": tex},
    )
    frame, hitboxes = renderer.render([cube], (-8.0, 8.0, -8.0, 8.0))
    assert frame.size == (320, 200)
    assert len(hitboxes) == 1

    app = DreamGarageApp(
        db_path=tmp_path / "g3d.db",
        cache_dir=cache_dir,
        env_path=tmp_path / ".env",
    )
    win = Garage3DWindow(app, db, g.id)
    win.update_idletasks()
    assert len(win.cars_3d) == 1
    win.destroy()
    app.destroy()


def test_ai_car_silhouette_and_contoured_faces() -> None:
    from src.car_ai_3d import build_contoured_car_faces, extract_side_profile

    # Synthetic RGBA side silhouette: lower hood on left, tall roof in middle
    side = Image.new("RGBA", (80, 40), (0, 0, 0, 0))
    for x in range(80):
        y_top = 18 if x < 25 else (4 if x < 55 else 16)
        for y in range(y_top, 40):
            side.putpixel((x, y), (30, 120, 220, 255))

    profile = extract_side_profile(side, slices=8)
    assert len(profile) == 8
    assert profile[3] > profile[0]

    tex = Image.new("RGBA", (64, 64), (30, 120, 220, 255))
    faces = build_contoured_car_faces(
        (0.0, 0.72, -1.0),
        (2.05, 1.36, 4.4),
        {"front": tex, "back": tex, "top": tex, "right": side, "left": side},
        profile=profile,
        paint_rgb=(30, 120, 220),
    )
    assert len(faces) == 19
