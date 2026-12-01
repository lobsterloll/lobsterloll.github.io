from __future__ import annotations

import hashlib
import json
import os
import re
import urllib.error
import urllib.parse
import urllib.request
import warnings
from dataclasses import dataclass
from io import BytesIO
from pathlib import Path
from typing import Optional

import requests
try:
    from ddgs import DDGS
except ImportError:
    from duckduckgo_search import DDGS
from PIL import Image, ImageDraw, ImageFont

from find_car_photo import (
    JPEG_QUALITY,
    check_and_shrink,
    download as fcp_download,
    remove_background,
)
from src.db import GarageDB

ENV_KEYS = (
    "IMAGE_SEARCH_PROVIDER",
    "SERPER_API_KEY",
    "GOOGLE_API_KEY",
    "GOOGLE_CSE_ID",
    "PEXELS_API_KEY",
)

COLOR_SWATCHES = {
    "red": (196, 30, 58),
    "guards red": (204, 28, 36),
    "crimson": (165, 25, 45),
    "blue": (37, 99, 235),
    "miami blue": (0, 159, 218),
    "sapphire": (25, 65, 160),
    "green": (22, 128, 72),
    "british racing green": (18, 66, 44),
    "yellow": (225, 185, 25),
    "orange": (234, 88, 12),
    "black": (28, 30, 34),
    "white": (235, 238, 242),
    "silver": (168, 175, 184),
    "gray": (107, 114, 128),
    "grey": (107, 114, 128),
    "chalk": (205, 206, 200),
    "purple": (118, 56, 178),
    "gold": (195, 152, 52),
}


class ImageServiceError(Exception):
    """User-facing error for image search, download, or validation failures."""


@dataclass
class ImageCandidate:
    title: str
    image_url: str = ""
    thumbnail_url: str = ""
    source: str = ""
    pil_image: Optional[Image.Image] = None


@dataclass
class SearchResult:
    candidates: list[ImageCandidate]
    provider: str
    notice: str = ""
    from_cache: bool = False
    cached_path: str = ""


def load_env_settings(env_path: str | Path = ".env") -> dict[str, str]:
    settings = {k: os.environ.get(k, "") for k in ENV_KEYS}
    if not settings["IMAGE_SEARCH_PROVIDER"]:
        settings["IMAGE_SEARCH_PROVIDER"] = "auto"

    path = Path(env_path)
    if not path.exists():
        return settings

    for raw_line in path.read_text(encoding="utf-8").splitlines():
        line = raw_line.strip()
        if not line or line.startswith("#") or "=" not in line:
            continue
        key, value = line.split("=", 1)
        key = key.strip()
        value = value.strip().strip('"').strip("'")
        if key in settings and value:
            settings[key] = value
    return settings


def save_env_settings(settings: dict[str, str], env_path: str | Path = ".env") -> None:
    path = Path(env_path)
    lines = ["# Dream Garage local configuration (do not commit secrets)"]
    for key in ENV_KEYS:
        val = settings.get(key, "").strip()
        lines.append(f"{key}={val}")
    path.write_text("\n".join(lines) + "\n", encoding="utf-8")


def build_query_key(car_query: str, color: str) -> str:
    combined = f"{car_query} {color}".lower()
    return " ".join(combined.split())


def _broaden_queries(car_query: str, color: str) -> list[str]:
    """Generate progressively broader search queries without dropping trim badges."""
    tokens = car_query.split()
    no_year = tokens[1:] if tokens and tokens[0].isdigit() and len(tokens[0]) == 4 else tokens
    base_car = " ".join(no_year)

    candidates = [
        f"{car_query} {color}".strip(),
        f"{base_car} {color}".strip(),
        base_car.strip(),
    ]
    seen: set[str] = set()
    unique: list[str] = []
    for q in candidates:
        norm = " ".join(q.split())
        if norm and norm.lower() not in seen:
            seen.add(norm.lower())
            unique.append(norm)
    return unique


def _score_search_item(query: str, item: dict) -> int:
    """Rank image results higher when title/URL matches exact model number & trim (e.g. 6 N vs 5)."""
    raw_text = f"{item.get('title', '')} {item.get('image', '')}".lower()
    # Normalize separators so '6-n', '6_n', '6n', and '6 n' all match cleanly.
    norm_text = re.sub(r"[-_/]+", " ", raw_text)
    compact_text = re.sub(r"(\d)\s+([a-z])\b", r"\1\2", norm_text)
    spaced_text = re.sub(r"(\d)([a-z])\b", r"\1 \2", norm_text)

    q_norm = re.sub(r"(\d)([a-z])\b", r"\1 \2", query.lower())
    tokens = [t for t in re.findall(r"[a-z0-9]+", q_norm) if not (t.isdigit() and len(t) == 4)]

    score = 0
    for tok in tokens:
        pattern = rf"\b{re.escape(tok)}\b"
        matched = bool(
            re.search(pattern, norm_text)
            or re.search(pattern, spaced_text)
            or re.search(pattern, compact_text)
        )
        if matched:
            score += 20 if (tok.isdigit() or len(tok) <= 2) else 10
        else:
            score -= 25 if (tok.isdigit() or len(tok) <= 2) else 5

    # Boost exact adjacent model+trim pairs like "6n" / "6 n" or "5n" / "5 n".
    for num, badge in re.findall(r"\b(\d+)\s+([a-z]{1,3})\b", q_norm):
        if re.search(rf"\b{num}\s*{badge}\b", norm_text):
            score += 35

    # Prefer landscape car photos over tall/square icons or banners.
    w = item.get("width") or 0
    h = item.get("height") or 0
    if isinstance(w, int) and isinstance(h, int) and w > 0 and h > 0:
        aspect = w / h
        if 1.2 <= aspect <= 2.3 and w >= 500:
            score += 15
        elif h > w:
            score -= 30
    return score


def _resolve_swatch_rgb(color: str) -> tuple[int, int, int]:
    lower = color.strip().lower()
    if lower in COLOR_SWATCHES:
        return COLOR_SWATCHES[lower]
    for name, rgb in COLOR_SWATCHES.items():
        if name in lower:
            return rgb
    digest = hashlib.md5(lower.encode("utf-8")).digest()
    return (60 + digest[0] % 140, 60 + digest[1] % 140, 60 + digest[2] % 140)


def _generate_mock_image(car_query: str, color: str, angle: str, idx: int) -> Image.Image:
    width, height = 640, 380
    bg_tones = [(22, 25, 32), (26, 29, 38), (20, 24, 30), (28, 31, 40)]
    bg = bg_tones[idx % len(bg_tones)]
    accent = _resolve_swatch_rgb(color or "Silver")

    img = Image.new("RGB", (width, height), bg)
    draw = ImageDraw.Draw(img)

    # Subtle studio floor & accent stripe
    draw.rectangle([0, height - 90, width, height], fill=(15, 17, 22))
    draw.rectangle([0, 0, width, 8], fill=accent)

    # Stylized car silhouette card
    body_x0, body_y0 = 110, 145
    body_x1, body_y1 = 530, 255
    draw.rounded_rectangle([body_x0, body_y0, body_x1, body_y1], radius=28, fill=accent)
    draw.polygon([(185, 150), (255, 102), (405, 102), (470, 150)], fill=accent)
    draw.polygon([(205, 146), (262, 110), (392, 110), (446, 146)], fill=(30, 36, 46))

    # Wheels
    for cx in (195, 445):
        draw.ellipse([cx - 38, 220, cx + 38, 296], fill=(14, 15, 18), outline=(90, 96, 110), width=4)
        draw.ellipse([cx - 18, 240, cx + 18, 276], fill=(55, 60, 70))

    font = ImageFont.load_default()
    title = car_query.strip() or "Dream Vehicle"
    color_label = f"Color: {color.strip() or 'Custom'}  |  {angle}"
    draw.text((28, 28), title[:48], fill=(242, 245, 250), font=font)
    draw.text((28, 50), color_label[:54], fill=(175, 182, 196), font=font)
    draw.text((28, height - 34), "OFFLINE PREVIEW CANDIDATE", fill=(120, 128, 145), font=font)
    return img


class ImageService:
    """Finds car+color candidate images, downloads URLs, and manages cache/images/."""

    def __init__(
        self,
        db: GarageDB,
        cache_dir: str | Path = "cache/images",
        env_path: str | Path = ".env",
        timeout: int = 8,
    ) -> None:
        self.db = db
        self.cache_dir = Path(cache_dir)
        self.cache_dir.mkdir(parents=True, exist_ok=True)
        self.env_path = Path(env_path)
        self.timeout = timeout

    def _cache_file_path(self, key_seed: str, ext: str = "jpg") -> Path:
        digest = hashlib.sha256(key_seed.encode("utf-8")).hexdigest()[:16]
        return self.cache_dir / f"{digest}.{ext}"

    def _http_json(
        self,
        url: str,
        headers: Optional[dict[str, str]] = None,
        payload: Optional[dict] = None,
    ) -> dict:
        req_headers = {"User-Agent": "DreamGarage/1.0"}
        if headers:
            req_headers.update(headers)
        data = None
        if payload is not None:
            data = json.dumps(payload).encode("utf-8")
            req_headers["Content-Type"] = "application/json"

        req = urllib.request.Request(url, data=data, headers=req_headers)
        try:
            with urllib.request.urlopen(req, timeout=self.timeout) as resp:
                raw = resp.read().decode("utf-8")
                return json.loads(raw)
        except urllib.error.HTTPError as exc:
            raise ImageServiceError(f"Search API error (HTTP {exc.code}).") from exc
        except (urllib.error.URLError, TimeoutError) as exc:
            raise ImageServiceError("Network timeout or unreachable search API.") from exc
        except json.JSONDecodeError as exc:
            raise ImageServiceError("Invalid JSON received from search API.") from exc

    def _fetch_image_bytes(self, url: str) -> Image.Image:
        parsed = urllib.parse.urlparse(url.strip())
        if parsed.scheme not in ("http", "https") or not parsed.netloc:
            raise ImageServiceError("Invalid image URL. Use http:// or https://.")
        try:
            data = fcp_download(url.strip(), timeout=self.timeout)
        except requests.HTTPError as exc:
            code = exc.response.status_code if exc.response is not None else "?"
            raise ImageServiceError(f"Could not download image (HTTP {code}).") from exc
        except requests.RequestException as exc:
            raise ImageServiceError("Image download timed out or failed.") from exc

        img = check_and_shrink(data)
        if img is None:
            raise ImageServiceError("Downloaded file is corrupt or not a valid image.")
        return img

    def _search_serper(self, query: str, api_key: str, limit: int) -> list[ImageCandidate]:
        data = self._http_json(
            "https://google.serper.dev/images",
            headers={"X-API-KEY": api_key},
            payload={"q": query, "num": limit},
        )
        items = data.get("images", [])[:limit]
        return [
            ImageCandidate(
                title=item.get("title", query),
                image_url=item.get("imageUrl", ""),
                thumbnail_url=item.get("thumbnailUrl", "") or item.get("imageUrl", ""),
                source="serper",
            )
            for item in items
            if item.get("imageUrl")
        ]

    def _search_google(
        self, query: str, api_key: str, cse_id: str, limit: int
    ) -> list[ImageCandidate]:
        params = urllib.parse.urlencode(
            {
                "q": query,
                "searchType": "image",
                "num": min(limit, 10),
                "key": api_key,
                "cx": cse_id,
            }
        )
        data = self._http_json(f"https://www.googleapis.com/customsearch/v1?{params}")
        items = data.get("items", [])[:limit]
        return [
            ImageCandidate(
                title=item.get("title", query),
                image_url=item.get("link", ""),
                thumbnail_url=item.get("image", {}).get("thumbnailLink", "")
                or item.get("link", ""),
                source="google",
            )
            for item in items
            if item.get("link")
        ]

    def _search_pexels(self, query: str, api_key: str, limit: int) -> list[ImageCandidate]:
        params = urllib.parse.urlencode({"query": query, "per_page": limit})
        data = self._http_json(
            f"https://api.pexels.com/v1/search?{params}",
            headers={"Authorization": api_key},
        )
        photos = data.get("photos", [])[:limit]
        return [
            ImageCandidate(
                title=photo.get("alt") or query,
                image_url=photo.get("src", {}).get("large", ""),
                thumbnail_url=photo.get("src", {}).get("medium", ""),
                source="pexels",
            )
            for photo in photos
            if photo.get("src", {}).get("large")
        ]

    def _search_wikimedia(self, query: str, limit: int) -> list[ImageCandidate]:
        params = urllib.parse.urlencode(
            {
                "action": "query",
                "generator": "search",
                "gsrnamespace": 6,
                "gsrsearch": query,
                "gsrlimit": max(limit * 2, 6),
                "prop": "imageinfo",
                "iiprop": "url|mime",
                "iiurlwidth": 640,
                "format": "json",
            }
        )
        data = self._http_json(f"https://commons.wikimedia.org/w/api.php?{params}")
        pages = data.get("query", {}).get("pages", {})
        results: list[ImageCandidate] = []
        for page in pages.values():
            info_list = page.get("imageinfo") or []
            if not info_list:
                continue
            info = info_list[0]
            mime = info.get("mime", "")
            if not mime.startswith("image/") or "svg" in mime:
                continue
            thumb = info.get("thumburl") or info.get("url", "")
            full = info.get("url") or thumb
            if not full:
                continue
            title = page.get("title", query).replace("File:", "")
            results.append(
                ImageCandidate(
                    title=title,
                    image_url=full,
                    thumbnail_url=thumb,
                    source="wikimedia",
                )
            )
            if len(results) >= limit:
                break
        return results

    def _search_duckduckgo(self, query: str, limit: int) -> list[ImageCandidate]:
        try:
            results = DDGS().images(query, max_results=max(limit * 5, 20))
        except Exception as exc:
            raise ImageServiceError(f"DuckDuckGo search failed: {exc}") from exc

        ranked = sorted(
            (item for item in results if item.get("image")),
            key=lambda item: _score_search_item(query, item),
            reverse=True,
        )
        return [
            ImageCandidate(
                title=item.get("title") or query,
                image_url=item.get("image", ""),
                thumbnail_url=item.get("thumbnail") or item.get("image", ""),
                source="duckduckgo",
            )
            for item in ranked
        ]

    def _mock_candidates(self, car_query: str, color: str, limit: int) -> list[ImageCandidate]:
        angles = ["Front 3/4", "Side Profile", "Rear 3/4", "Studio Shot"]
        return [
            ImageCandidate(
                title=f"{car_query} ({angles[i % len(angles)]})",
                source="mock",
                pil_image=_generate_mock_image(car_query, color, angles[i % len(angles)], i),
            )
            for i in range(limit)
        ]

    def _pick_provider(self, settings: dict[str, str]) -> str:
        preferred = settings.get("IMAGE_SEARCH_PROVIDER", "auto").lower()
        if preferred != "auto":
            return preferred
        if settings.get("SERPER_API_KEY"):
            return "serper"
        if settings.get("GOOGLE_API_KEY") and settings.get("GOOGLE_CSE_ID"):
            return "google"
        if settings.get("PEXELS_API_KEY"):
            return "pexels"
        return "duckduckgo"

    def find_candidates(
        self,
        car_query: str,
        color: str = "",
        limit: int = 4,
        force_refresh: bool = False,
    ) -> SearchResult:
        clean_car = car_query.strip()
        if not clean_car:
            raise ImageServiceError("Enter a car (e.g., 2024 Porsche 911 GT3) first.")

        query_key = build_query_key(clean_car, color)
        if not force_refresh:
            cached = self.db.get_cached_image(query_key)
            if cached:
                return SearchResult(
                    candidates=[],
                    provider="cache",
                    notice="Loaded from local image cache.",
                    from_cache=True,
                    cached_path=cached,
                )

        settings = load_env_settings(self.env_path)
        provider = self._pick_provider(settings)
        search_text = f"{clean_car} {color}".strip()

        if provider == "mock":
            return SearchResult(
                candidates=self._mock_candidates(clean_car, color, limit),
                provider="mock",
                notice="No API key configured — showing offline preview candidates. Add a key in Settings or .env for live search.",
            )

        try:
            if provider == "serper":
                key = settings.get("SERPER_API_KEY", "")
                if not key:
                    raise ImageServiceError("SERPER_API_KEY is missing.")
                candidates = self._search_serper(search_text, key, limit)
            elif provider == "google":
                key = settings.get("GOOGLE_API_KEY", "")
                cse = settings.get("GOOGLE_CSE_ID", "")
                if not key or not cse:
                    raise ImageServiceError("GOOGLE_API_KEY or GOOGLE_CSE_ID is missing.")
                candidates = self._search_google(search_text, key, cse, limit)
            elif provider == "pexels":
                key = settings.get("PEXELS_API_KEY", "")
                if not key:
                    raise ImageServiceError("PEXELS_API_KEY is missing.")
                candidates = self._search_pexels(search_text, key, limit)
            elif provider == "duckduckgo":
                for q in _broaden_queries(clean_car, color):
                    try:
                        candidates = self._search_duckduckgo(q, limit)
                    except ImageServiceError:
                        candidates = []
                        break
                    if candidates:
                        break
                if not candidates:
                    provider = "wikimedia"
                    for q in _broaden_queries(clean_car, color):
                        candidates = self._search_wikimedia(q, limit)
                        if candidates:
                            break
            elif provider == "wikimedia":
                for q in _broaden_queries(clean_car, color):
                    candidates = self._search_wikimedia(q, limit)
                    if candidates:
                        break
            else:
                candidates = self._mock_candidates(clean_car, color, limit)
        except ImageServiceError as exc:
            return SearchResult(
                candidates=self._mock_candidates(clean_car, color, limit),
                provider="mock",
                notice=f"{exc} Showing offline preview candidates instead.",
            )

        if not candidates:
            return SearchResult(
                candidates=self._mock_candidates(clean_car, color, limit),
                provider="mock",
                notice="No live results found. Showing offline preview candidates.",
            )

        # Fetch thumbnail previews for each remote candidate; skip broken thumbnails gracefully.
        valid_candidates: list[ImageCandidate] = []
        for cand in candidates:
            thumb_target = cand.thumbnail_url or cand.image_url
            try:
                cand.pil_image = self._fetch_image_bytes(thumb_target)
                valid_candidates.append(cand)
                if len(valid_candidates) >= limit:
                    break
            except ImageServiceError:
                continue

        if not valid_candidates:
            return SearchResult(
                candidates=self._mock_candidates(clean_car, color, limit),
                provider="mock",
                notice="Candidate thumbnails failed to load. Showing offline preview candidates.",
            )

        return SearchResult(
            candidates=valid_candidates,
            provider=provider,
            notice=f"Found {len(valid_candidates)} candidates via {provider}.",
        )

    def _save_image(
        self,
        img: Image.Image,
        seed: str,
        cutout: bool = False,
        query_key: str = "",
        source_url: str = "",
        persist_cache: bool = True,
    ) -> str:
        if cutout:
            try:
                img = remove_background(img)
            except ImportError as exc:
                raise ImageServiceError(
                    "Background removal requires 'rembg'. Run: pip install rembg"
                ) from exc
            dest = self._cache_file_path(seed, ext="png")
            img.save(dest, format="PNG")
        else:
            dest = self._cache_file_path(seed, ext="jpg")
            img.convert("RGB").save(dest, format="JPEG", quality=JPEG_QUALITY)

        if persist_cache and query_key:
            self.db.save_cached_image(query_key, str(dest), source_url)
        return str(dest)

    def cache_candidate(
        self, candidate: ImageCandidate, query_key: str, cutout: bool = False
    ) -> str:
        img: Optional[Image.Image] = None
        if candidate.pil_image is not None and max(candidate.pil_image.size) >= 600:
            img = candidate.pil_image.convert("RGB")
        elif candidate.image_url:
            try:
                img = self._fetch_image_bytes(candidate.image_url)
            except ImageServiceError:
                if candidate.pil_image is not None:
                    img = candidate.pil_image.convert("RGB")
                else:
                    raise
        elif candidate.pil_image is not None:
            img = candidate.pil_image.convert("RGB")
        else:
            raise ImageServiceError("Selected candidate has no image data.")

        return self._save_image(
            img,
            seed=query_key,
            cutout=cutout,
            query_key=query_key,
            source_url=candidate.image_url,
            persist_cache=candidate.source != "mock",
        )

    def cache_from_url(self, url: str, query_key: str = "", cutout: bool = False) -> str:
        img = self._fetch_image_bytes(url)
        seed = query_key or url.strip()
        return self._save_image(
            img, seed=seed, cutout=cutout, query_key=query_key, source_url=url.strip()
        )

    def cache_from_local_file(
        self, file_path: str | Path, query_key: str = "", cutout: bool = False
    ) -> str:
        src = Path(file_path)
        if not src.exists():
            raise ImageServiceError("Selected file does not exist.")
        try:
            with Image.open(src) as img:
                rgb = img.convert("RGB")
        except Exception as exc:
            raise ImageServiceError("Selected file is not a supported image.") from exc

        seed = query_key or f"local:{src.resolve()}:{src.stat().st_mtime_ns}"
        return self._save_image(
            rgb, seed=seed, cutout=cutout, query_key=query_key, source_url=str(src)
        )

    def cutout_existing_image(self, image_path: str | Path, query_key: str = "") -> str:
        src = Path(image_path)
        if not src.exists():
            raise ImageServiceError("No photo loaded to cut out.")
        with Image.open(src) as img:
            rgb = img.convert("RGB")
        seed = query_key or f"cutout:{src.stem}"
        return self._save_image(
            rgb,
            seed=seed,
            cutout=True,
            query_key=query_key,
            source_url=str(src),
            persist_cache=bool(query_key),
        )

    def find_5_side_photos(
        self, car_query: str, color: str = "", fallback_image: str = ""
    ) -> dict[str, str]:
        """Find and cache Front, Back, Top, Right, and Left real photos for the 3D car cube."""
        view_hints = {
            "img_front": "front",
            "img_back": "rear",
            "img_top": "top view",
            "img_right": "side",
            "img_left": "side profile",
        }
        paths: dict[str, str] = {}
        for field, hint in view_hints.items():
            view_query = f"{car_query} {hint}".strip()
            qkey = build_query_key(view_query, color)
            try:
                res = self.find_candidates(view_query, color, limit=4)
                if res.from_cache and res.cached_path:
                    paths[field] = res.cached_path
                elif res.candidates and res.provider != "mock":
                    paths[field] = self.cache_candidate(res.candidates[0], qkey)
                else:
                    paths[field] = fallback_image
            except ImageServiceError:
                paths[field] = fallback_image
        return paths
