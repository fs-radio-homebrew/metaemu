#!/usr/bin/env python3
"""
Generate product images for each radio listed in LIST.md using
Alibaba Cloud DashScope wan2.7-image model (token-plan endpoint).

Usage:
  1. Place your DashScope API key in:  .config/dashscope_api_key.txt
  2. Run:  python3 generate_skins.py
"""

import json
import re
import sys
import time
import urllib.request
import urllib.error
from pathlib import Path
from PIL import Image
from io import BytesIO

# ── Configuration ──────────────────────────────────────────────────────
SKIN_DIR = Path(__file__).resolve().parent
LIST_FILE = SKIN_DIR / "LIST.md"
KEY_FILE = SKIN_DIR / ".config" / "dashscope_api_key.txt"

HOST = "https://token-plan.ap-southeast-1.maas.aliyuncs.com"
API_URL = f"{HOST}/compatible-mode/v1/chat/completions"
MODEL = "wan2.7-image"
REQUEST_TIMEOUT = 180  # seconds per request (image gen can be slow)
RETRY_COUNT = 2
RETRY_DELAY = 10
MAX_WIDTH = 1024  # max output width in pixels


def load_api_key():
    if not KEY_FILE.exists():
        print(f"ERROR: API key not found at {KEY_FILE}")
        sys.exit(1)
    key = KEY_FILE.read_text().strip()
    if not key:
        print(f"ERROR: API key file is empty: {KEY_FILE}")
        sys.exit(1)
    return key


def parse_list():
    """Parse LIST.md → list of (code, name)."""
    entries = []
    pattern = re.compile(r"FS2026-0500-(\d{4})`?:\s*(.+)")
    for line in LIST_FILE.read_text().splitlines():
        m = pattern.search(line)
        if m:
            code = m.group(1)
            name = m.group(2).strip()
            # Clean markdown artifacts
            name = re.sub(r"\[.*?\]\(.*?\)", "", name).strip()
            name = re.sub(r"[*_`]", "", name).strip()
            entries.append((code, name))
    return entries


def generate_image(api_key, radio_name):
    """Call DashScope chat completions with wan2.7-image. Returns image URL."""
    prompt = (
        f"Straight-on flat front studio product photo of the {radio_name} "
        f"internet radio, front panel and display side, "
        f"even studio lighting, no angle or perspective, "
        f"clean white background, high-resolution product catalog style."
    )
    payload = json.dumps({
        "model": MODEL,
        "messages": [
            {
                "role": "user",
                "content": [
                    {"type": "text", "text": prompt}
                ]
            }
        ],
    }).encode()

    req = urllib.request.Request(
        API_URL,
        data=payload,
        headers={
            "Authorization": f"Bearer {api_key}",
            "Content-Type": "application/json",
        },
        method="POST",
    )

    with urllib.request.urlopen(req, timeout=REQUEST_TIMEOUT) as resp:
        body = json.loads(resp.read())

    choices = body.get("output", {}).get("choices", [])
    if not choices:
        raise RuntimeError(f"No choices in response: {body}")

    content = choices[0].get("message", {}).get("content", [])
    if not content:
        raise RuntimeError(f"No content in response: {body}")

    for item in content:
        if item.get("type") == "image" and item.get("image"):
            return item["image"]

    raise RuntimeError(f"No image URL found in response: {body}")


def download_and_resize(url, dest_path, max_width):
    """Download image, resize to max_width px, save as PNG."""
    req = urllib.request.Request(url)
    with urllib.request.urlopen(req, timeout=120) as resp:
        img_data = resp.read()

    img = Image.open(BytesIO(img_data)).convert("RGB")

    if img.width > max_width:
        ratio = max_width / img.width
        new_h = int(img.height * ratio)
        img = img.resize((max_width, new_h), Image.LANCZOS)

    img.save(dest_path, "PNG")
    return img.size


def main():
    api_key = load_api_key()
    entries = parse_list()
    all_codes = [c for c, _ in entries]
    done = {c for c in all_codes if (SKIN_DIR / f"{c}.png").exists()}

    # Skip ??? entries
    todo = [(code, name) for code, name in entries
            if code not in done and name != "???"]

    skipped_unknown = sum(1 for _, n in entries if n == "???")

    print(f"Total: {len(entries)} | Existing: {len(done)} | "
          f"To generate: {len(todo)} | Skipped (???): {skipped_unknown}")

    if not todo:
        print("All images already exist. Nothing to do.")
        return

    failed = []
    for i, (code, name) in enumerate(todo, 1):
        dest = SKIN_DIR / f"{code}.png"
        print(f"[{i}/{len(todo)}] {code} — {name}", flush=True)

        success = False
        for attempt in range(1, RETRY_COUNT + 1):
            try:
                t0 = time.time()
                img_url = generate_image(api_key, name)
                final_size = download_and_resize(img_url, dest, MAX_WIDTH)
                elapsed = time.time() - t0
                size_kb = dest.stat().st_size / 1024
                print(f"  ✅ {code}.png ({final_size[0]}x{final_size[1]}, {size_kb:.0f} KB, {elapsed:.1f}s)")
                success = True
                break
            except Exception as e:
                if attempt < RETRY_COUNT:
                    print(f"  ⚠️  Attempt {attempt} failed: {e} — retrying in {RETRY_DELAY}s...")
                    time.sleep(RETRY_DELAY)
                else:
                    print(f"  ❌ Failed after {RETRY_COUNT} attempts: {e}")
                    failed.append((code, name, str(e)))

        # Small delay between requests to be polite
        if success:
            time.sleep(1)

    print(f"\n{'='*60}")
    print(f"Done: {len(todo) - len(failed)}/{len(todo)} succeeded")
    if failed:
        print(f"Failed ({len(failed)}):")
        for code, name, err in failed:
            print(f"  {code} ({name}): {err}")
        fail_file = SKIN_DIR / ".config" / "failed.txt"
        with open(fail_file, "w") as f:
            for code, name, err in failed:
                f.write(f"{code}: {name} — {err}\n")
        print(f"\nFailed list saved to: {fail_file}")


if __name__ == "__main__":
    main()
