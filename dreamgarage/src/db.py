from __future__ import annotations

import sqlite3
from contextlib import contextmanager
from dataclasses import dataclass
from pathlib import Path
from typing import Iterator, Optional


@dataclass
class Garage:
    id: int
    name: str
    created_at: str


@dataclass
class Vehicle:
    id: int
    garage_id: int
    year: int
    make: str
    model: str
    trim: str
    color: str
    role: str
    estimated_price: float
    notes: str
    mods: str
    image_path: str
    created_at: str
    img_front: str = ""
    img_back: str = ""
    img_top: str = ""
    img_right: str = ""
    img_left: str = ""


VIEW_COLUMNS = ("img_front", "img_back", "img_top", "img_right", "img_left")


class GarageDB:
    """Lightweight SQLite persistence for garages, vehicles, and image cache."""

    def __init__(self, db_path: str | Path = "dreamgarage.db") -> None:
        self.db_path = Path(db_path)
        self.db_path.parent.mkdir(parents=True, exist_ok=True)
        self._init_schema()

    @contextmanager
    def _connect(self) -> Iterator[sqlite3.Connection]:
        conn = sqlite3.connect(self.db_path)
        conn.row_factory = sqlite3.Row
        conn.execute("PRAGMA foreign_keys = ON")
        try:
            yield conn
            conn.commit()
        except Exception:
            conn.rollback()
            raise
        finally:
            conn.close()

    def _init_schema(self) -> None:
        with self._connect() as conn:
            conn.executescript(
                """
                CREATE TABLE IF NOT EXISTS garages (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    name TEXT NOT NULL UNIQUE,
                    created_at TEXT NOT NULL DEFAULT (datetime('now'))
                );

                CREATE TABLE IF NOT EXISTS vehicles (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    garage_id INTEGER NOT NULL,
                    year INTEGER NOT NULL,
                    make TEXT NOT NULL,
                    model TEXT NOT NULL,
                    trim TEXT NOT NULL DEFAULT '',
                    color TEXT NOT NULL DEFAULT '',
                    role TEXT NOT NULL DEFAULT 'Weekend',
                    estimated_price REAL NOT NULL DEFAULT 0,
                    notes TEXT NOT NULL DEFAULT '',
                    mods TEXT NOT NULL DEFAULT '',
                    image_path TEXT NOT NULL DEFAULT '',
                    created_at TEXT NOT NULL DEFAULT (datetime('now')),
                    FOREIGN KEY (garage_id) REFERENCES garages(id) ON DELETE CASCADE
                );

                CREATE TABLE IF NOT EXISTS image_cache (
                    query_key TEXT PRIMARY KEY,
                    local_path TEXT NOT NULL,
                    source_url TEXT NOT NULL DEFAULT '',
                    created_at TEXT NOT NULL DEFAULT (datetime('now'))
                );
                """
            )
            existing = {
                row["name"]
                for row in conn.execute("PRAGMA table_info(vehicles)").fetchall()
            }
            for col in VIEW_COLUMNS:
                if col not in existing:
                    conn.execute(
                        f"ALTER TABLE vehicles ADD COLUMN {col} TEXT NOT NULL DEFAULT ''"
                    )

    def ensure_default_garage(self) -> Garage:
        garages = self.list_garages()
        if garages:
            return garages[0]
        return self.create_garage("My Dream Garage")

    def list_garages(self) -> list[Garage]:
        with self._connect() as conn:
            rows = conn.execute(
                "SELECT id, name, created_at FROM garages ORDER BY id ASC"
            ).fetchall()
        return [Garage(**dict(row)) for row in rows]

    def create_garage(self, name: str) -> Garage:
        clean_name = name.strip()
        if not clean_name:
            raise ValueError("Garage name cannot be empty.")
        with self._connect() as conn:
            cursor = conn.execute(
                "INSERT INTO garages (name) VALUES (?)",
                (clean_name,),
            )
            row = conn.execute(
                "SELECT id, name, created_at FROM garages WHERE id = ?",
                (cursor.lastrowid,),
            ).fetchone()
        return Garage(**dict(row))

    def rename_garage(self, garage_id: int, new_name: str) -> None:
        clean_name = new_name.strip()
        if not clean_name:
            raise ValueError("Garage name cannot be empty.")
        with self._connect() as conn:
            conn.execute(
                "UPDATE garages SET name = ? WHERE id = ?",
                (clean_name, garage_id),
            )

    def delete_garage(self, garage_id: int) -> None:
        with self._connect() as conn:
            conn.execute("DELETE FROM garages WHERE id = ?", (garage_id,))

    def list_vehicles(self, garage_id: int) -> list[Vehicle]:
        with self._connect() as conn:
            rows = conn.execute(
                """
                SELECT id, garage_id, year, make, model, trim, color, role,
                       estimated_price, notes, mods, image_path, created_at,
                       img_front, img_back, img_top, img_right, img_left
                FROM vehicles
                WHERE garage_id = ?
                ORDER BY id DESC
                """,
                (garage_id,),
            ).fetchall()
        return [Vehicle(**dict(row)) for row in rows]

    def get_vehicle(self, vehicle_id: int) -> Optional[Vehicle]:
        with self._connect() as conn:
            row = conn.execute(
                """
                SELECT id, garage_id, year, make, model, trim, color, role,
                       estimated_price, notes, mods, image_path, created_at,
                       img_front, img_back, img_top, img_right, img_left
                FROM vehicles
                WHERE id = ?
                """,
                (vehicle_id,),
            ).fetchone()
        return Vehicle(**dict(row)) if row else None

    def add_vehicle(
        self,
        garage_id: int,
        year: int,
        make: str,
        model: str,
        trim: str = "",
        color: str = "",
        role: str = "Weekend",
        estimated_price: float = 0.0,
        notes: str = "",
        mods: str = "",
        image_path: str = "",
        img_front: str = "",
        img_back: str = "",
        img_top: str = "",
        img_right: str = "",
        img_left: str = "",
    ) -> Vehicle:
        with self._connect() as conn:
            cursor = conn.execute(
                """
                INSERT INTO vehicles (
                    garage_id, year, make, model, trim, color, role,
                    estimated_price, notes, mods, image_path,
                    img_front, img_back, img_top, img_right, img_left
                )
                VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                """,
                (
                    garage_id,
                    int(year),
                    make.strip(),
                    model.strip(),
                    trim.strip(),
                    color.strip(),
                    role.strip() or "Weekend",
                    float(estimated_price),
                    notes.strip(),
                    mods.strip(),
                    image_path.strip(),
                    img_front.strip(),
                    img_back.strip(),
                    img_top.strip(),
                    img_right.strip(),
                    img_left.strip(),
                ),
            )
            vehicle_id = cursor.lastrowid
        created = self.get_vehicle(int(vehicle_id))
        assert created is not None
        return created

    def update_vehicle(
        self,
        vehicle_id: int,
        year: int,
        make: str,
        model: str,
        trim: str = "",
        color: str = "",
        role: str = "Weekend",
        estimated_price: float = 0.0,
        notes: str = "",
        mods: str = "",
        image_path: str = "",
        img_front: str = "",
        img_back: str = "",
        img_top: str = "",
        img_right: str = "",
        img_left: str = "",
    ) -> Optional[Vehicle]:
        with self._connect() as conn:
            conn.execute(
                """
                UPDATE vehicles
                SET year = ?, make = ?, model = ?, trim = ?, color = ?,
                    role = ?, estimated_price = ?, notes = ?, mods = ?, image_path = ?,
                    img_front = ?, img_back = ?, img_top = ?, img_right = ?, img_left = ?
                WHERE id = ?
                """,
                (
                    int(year),
                    make.strip(),
                    model.strip(),
                    trim.strip(),
                    color.strip(),
                    role.strip() or "Weekend",
                    float(estimated_price),
                    notes.strip(),
                    mods.strip(),
                    image_path.strip(),
                    img_front.strip(),
                    img_back.strip(),
                    img_top.strip(),
                    img_right.strip(),
                    img_left.strip(),
                    vehicle_id,
                ),
            )
        return self.get_vehicle(vehicle_id)

    def delete_vehicle(self, vehicle_id: int) -> None:
        with self._connect() as conn:
            conn.execute("DELETE FROM vehicles WHERE id = ?", (vehicle_id,))

    def get_garage_stats(self, garage_id: int) -> dict[str, float | int]:
        with self._connect() as conn:
            row = conn.execute(
                """
                SELECT COUNT(*) AS car_count,
                       COALESCE(SUM(estimated_price), 0) AS total_value
                FROM vehicles
                WHERE garage_id = ?
                """,
                (garage_id,),
            ).fetchone()
        return {
            "car_count": int(row["car_count"]),
            "total_value": float(row["total_value"]),
        }

    def get_cached_image(self, query_key: str) -> Optional[str]:
        with self._connect() as conn:
            row = conn.execute(
                "SELECT local_path FROM image_cache WHERE query_key = ?",
                (query_key,),
            ).fetchone()
        if not row:
            return None
        path = Path(row["local_path"])
        return str(path) if path.exists() else None

    def save_cached_image(
        self, query_key: str, local_path: str, source_url: str = ""
    ) -> None:
        with self._connect() as conn:
            conn.execute(
                """
                INSERT INTO image_cache (query_key, local_path, source_url)
                VALUES (?, ?, ?)
                ON CONFLICT(query_key) DO UPDATE SET
                    local_path = excluded.local_path,
                    source_url = excluded.source_url,
                    created_at = datetime('now')
                """,
                (query_key, local_path, source_url),
            )
