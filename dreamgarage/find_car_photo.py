"""
find_car_photo.py — how the Dream Garage finds a car photo, in plain Python.

What it does, step by step (this is the same pipeline the garage uses):
  1. SEARCH  — search the web for images of the car (plus its colour).
  2. DOWNLOAD — download the image file, try the next result if one fails.
  3. CHECK   — open it with Pillow and fully decode it. A file can LOOK
               fine but be corrupt halfway through, so we decode every
               pixel (img.load()) and treat any warning/error as a fail.
  4. SHRINK  — resize so the longest side is at most 1024 px, save as
               JPEG quality 80. Keeps the file small (under ~400 KB).
  5. CUT OUT — (optional) remove the background with rembg, which is
               the U²-Net AI model. It keeps only the car, transparent
               everywhere else. Needs: pip install rembg

Usage:
  python3 find_car_photo.py "Hyundai Elantra N" "Performance Blue"
  python3 find_car_photo.py "Genesis G90" "black" --cutout
"""

import argparse
import io
import sys
import warnings

import requests
from duckduckgo_search import DDGS
from PIL import Image

MAX_SIDE = 1024          # longest side in pixels
JPEG_QUALITY = 80        # JPEG quality, like the garage uses
HEADERS = {"User-Agent": "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)"}


def search_images(query, max_results=8):
    """Step 1: search the web for images. Returns a list of image URLs."""
    with DDGS() as ddgs:
        results = ddgs.images(query, max_results=max_results)
    return [r["image"] for r in results]


def download(url, timeout=15):
    """Step 2: download the raw bytes of one image."""
    resp = requests.get(url, headers=HEADERS, timeout=timeout)
    resp.raise_for_status()
    return resp.content


def check_and_shrink(raw_bytes):
    """
    Steps 3 + 4: strictly validate the image, then shrink it.
    Returns a PIL Image ready to save, or None if the file is bad.
    """
    try:
        with warnings.catch_warnings():
            # Any warning while decoding = corrupt file, reject it.
            warnings.simplefilter("error")
            img = Image.open(io.BytesIO(raw_bytes))
            img.load()  # decode EVERY pixel, not just the header
    except Exception as e:
        print(f"  rejected (bad file): {e}")
        return None

    img = img.convert("RGB")  # JPEG can't store transparency

    # Shrink so the longest side is at most MAX_SIDE, keeping the shape.
    if max(img.size) > MAX_SIDE:
        img.thumbnail((MAX_SIDE, MAX_SIDE), Image.LANCZOS)

    return img


def remove_background(img):
    """Step 5 (optional): cut out the background with the U²-Net AI."""
    from rembg import remove

    return remove(img)  # returns a PIL Image with a transparent background


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("car", help='e.g. "Hyundai Elantra N"')
    parser.add_argument("colour", nargs="?", default="",
                        help='e.g. "Performance Blue" (optional)')
    parser.add_argument("--cutout", action="store_true",
                        help="also remove the background (needs rembg)")
    parser.add_argument("--out", default="car.jpg",
                        help="output file (default: car.jpg)")
    args = parser.parse_args()

    query = f"{args.car} {args.colour}".strip()
    print(f"Searching for: {query}")

    for url in search_images(query):
        print(f"Trying: {url[:80]}...")
        try:
            raw = download(url)
        except Exception as e:
            print(f"  download failed: {e}")
            continue

        img = check_and_shrink(raw)
        if img is None:
            continue  # corrupt file — try the next result

        if args.cutout:
            print("Removing background with U²-Net...")
            img = remove_background(img)
            out = args.out.rsplit(".", 1)[0] + ".png"  # PNG keeps transparency
            img.save(out)
        else:
            img.save(args.out, "JPEG", quality=JPEG_QUALITY)
            out = args.out

        print(f"Saved: {out}  ({img.size[0]}x{img.size[1]})")
        return

    print("No good photo found — try a different search.")
    sys.exit(1)


if __name__ == "__main__":
    main()
