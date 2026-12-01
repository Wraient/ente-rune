#!/usr/bin/env python3
"""Generate a realistic, deterministic Ente Photos test library.

Creates ~400 real photos from picsum.photos, 3 short free sample MP4 videos
from test-videos.co.uk, and 3 deterministic PNG UI screenshots organized into
album folders (Travel, Family, Screenshots, Camera) under the target directory.

Uses Python 3 stdlib only (plus optional exiftool/exiv2/ffmpeg if installed,
with os.utime fallback for file modification timestamps). Idempotent.
"""

from __future__ import annotations

import argparse
import concurrent.futures
from dataclasses import dataclass
from datetime import datetime, timedelta
import json
import os
from pathlib import Path
import random
import shutil
import struct
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request
import zlib

DEFAULT_OUT_DIR = Path.home() / ".cache" / "ente-test-library"
MAX_TOTAL_BYTES = 700 * 1024 * 1024  # 700 MiB ceiling
MAX_VIDEO_BYTES = 5 * 1024 * 1024    # 5 MiB per video
MAX_PHOTO_BYTES = 20 * 1024 * 1024   # 20 MiB per photo; reads stop past this
USER_AGENT = "ente-rune-test-library/1.0"

# Year distribution for 400 photos: heavier density in recent years (2016-2026,
# bounded <= 2026-11-28 so no timestamps fall in the future).
YEAR_COUNTS: dict[int, int] = {
    2016: 12,
    2017: 14,
    2018: 18,
    2019: 22,
    2020: 26,
    2021: 32,
    2022: 40,
    2023: 48,
    2024: 58,
    2025: 65,
    2026: 65,
}

# Same-day bursts (10-20 photos each) to exercise date grouping in timeline UIs.
BURSTS: list[tuple[str, str, int]] = [
    ("2019-07-14", "Travel", 12),
    ("2022-10-03", "Family", 15),
    ("2024-08-19", "Travel", 18),
    ("2025-12-25", "Family", 14),
    ("2026-06-21", "Camera", 16),
    ("2026-10-12", "Travel", 12),
]

ALBUM_TARGETS: dict[str, int] = {
    "Travel": 120,
    "Family": 80,
    "Camera": 200,
}

# Mixed dimensions: mostly 3000-4000px landscape/portrait, some 1080px, few panoramas.
# Note: picsum.photos returns HTTP 400 for dimensions > 5000px, so panoramas use <= 5000px.
LANDSCAPE_HI: list[tuple[int, int]] = [(3600, 2400), (4000, 3000), (3200, 2133), (3840, 2560)]
PORTRAIT_HI: list[tuple[int, int]] = [(2400, 3600), (3000, 4000), (2133, 3200), (2560, 3840)]
MEDIUM_1080: list[tuple[int, int]] = [(1920, 1080), (1080, 1920), (1080, 1080), (1440, 1080), (1080, 1350)]
PANORAMA: list[tuple[int, int]] = [(5000, 1250), (4800, 1200), (4000, 1000)]

VIDEO_SPECS: list[tuple[str, str, datetime]] = [
    (
        "https://test-videos.co.uk/vids/bigbuckbunny/mp4/h264/360/Big_Buck_Bunny_360_10s_1MB.mp4",
        "Camera",
        datetime(2023, 4, 18, 16, 22, 10),
    ),
    (
        "https://test-videos.co.uk/vids/jellyfish/mp4/h264/360/Jellyfish_360_10s_1MB.mp4",
        "Camera",
        datetime(2025, 3, 22, 11, 5, 42),
    ),
    (
        "https://test-videos.co.uk/vids/sintel/mp4/h264/360/Sintel_360_10s_1MB.mp4",
        "Camera",
        datetime(2026, 9, 8, 19, 44, 15),
    ),
]

ALBUMS = ["Travel", "Family", "Screenshots", "Camera"]

SCREENSHOT_SPECS: list[tuple[str, int, int, str, datetime]] = [
    ("dark_gallery", 1440, 900, "Screenshots", datetime(2024, 5, 11, 14, 12, 33)),
    ("light_settings", 1280, 800, "Screenshots", datetime(2025, 9, 3, 9, 47, 19)),
    ("mobile_timeline", 1080, 1920, "Screenshots", datetime(2026, 11, 15, 21, 3, 51)),
]


@dataclass(frozen=True)
class PhotoSlot:
    index: int
    album: str
    width: int
    height: int
    captured_at: datetime
    filename: str


def build_photo_plan(seed: int = 20261201) -> list[PhotoSlot]:
    """Build a deterministic 400-photo schedule across albums, sizes, and 2016-2026 dates."""
    rng = random.Random(seed)
    slots_raw: list[tuple[str, datetime]] = []
    used_timestamps: set[datetime] = set()
    year_remaining = dict(YEAR_COUNTS)

    # 1. Allocate same-day burst events first.
    for day_str, album, count in BURSTS:
        base_day = datetime.strptime(day_str, "%Y-%m-%d")
        year_remaining[base_day.year] -= count
        for i in range(count):
            dt = base_day + timedelta(hours=9, minutes=i * 17 + rng.randint(0, 8), seconds=rng.randint(0, 59))
            while dt in used_timestamps:
                dt += timedelta(seconds=1)
            used_timestamps.add(dt)
            slots_raw.append((album, dt))

    # 2. Allocate remaining album quotas across remaining year quotas.
    album_counts_so_far = {k: 0 for k in ALBUM_TARGETS}
    for album, _ in slots_raw:
        album_counts_so_far[album] += 1

    remaining_albums: list[str] = []
    for album, target in ALBUM_TARGETS.items():
        remaining_albums.extend([album] * (target - album_counts_so_far[album]))
    rng.shuffle(remaining_albums)

    remaining_dates: list[datetime] = []
    for year, count in sorted(year_remaining.items()):
        assert count >= 0, f"Burst count exceeded year {year} allocation"
        start_dt = datetime(year, 1, 2, 7, 0, 0)
        end_dt = datetime(year, 11, 28, 22, 0, 0) if year == 2026 else datetime(year, 12, 30, 22, 0, 0)
        span_seconds = int((end_dt - start_dt).total_seconds())
        for _ in range(count):
            dt = start_dt + timedelta(seconds=rng.randint(0, span_seconds))
            while dt in used_timestamps:
                dt += timedelta(seconds=1)
            used_timestamps.add(dt)
            remaining_dates.append(dt)

    assert len(remaining_albums) == len(remaining_dates)
    for album, dt in zip(remaining_albums, remaining_dates):
        slots_raw.append((album, dt))

    # Sort chronologically so filenames IMG_<date>_<n>.jpg have clean sequence numbers.
    slots_raw.sort(key=lambda item: (item[1], item[0]))

    # Assign size tiers: 180 landscape hi-res, 120 portrait hi-res, 84 1080px, 16 panoramas.
    dims: list[tuple[int, int]] = (
        [rng.choice(LANDSCAPE_HI) for _ in range(180)]
        + [rng.choice(PORTRAIT_HI) for _ in range(120)]
        + [rng.choice(MEDIUM_1080) for _ in range(84)]
        + [rng.choice(PANORAMA) for _ in range(16)]
    )
    rng.shuffle(dims)

    day_seq: dict[tuple[str, str], int] = {}
    plan: list[PhotoSlot] = []
    for idx, ((album, dt), (w, h)) in enumerate(zip(slots_raw, dims)):
        day_key = dt.strftime("%Y%m%d")
        seq = day_seq.get((album, day_key), 0) + 1
        day_seq[(album, day_key)] = seq
        filename = f"IMG_{day_key}_{seq:03d}.jpg"
        plan.append(PhotoSlot(index=idx, album=album, width=w, height=h, captured_at=dt, filename=filename))
    return plan


def set_media_timestamps(
    path: Path,
    dt: datetime,
    exif_tool: str | None,
    exiv2_bin: str | None,
    ffmpeg_bin: str | None,
) -> None:
    """Apply EXIF/container creation timestamp when tools exist, and always set file mtime."""
    exif_str = dt.strftime("%Y:%m:%d %H:%M:%S")
    suffix = path.suffix.lower()

    if suffix in {".jpg", ".jpeg"}:
        if exif_tool:
            subprocess.run(
                [
                    exif_tool,
                    "-q",
                    "-overwrite_original",
                    f"-DateTimeOriginal={exif_str}",
                    f"-CreateDate={exif_str}",
                    f"-ModifyDate={exif_str}",
                    str(path),
                ],
                check=False,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
        elif exiv2_bin:
            subprocess.run(
                [
                    exiv2_bin,
                    "-M", f"set Exif.Photo.DateTimeOriginal {exif_str}",
                    "-M", f"set Exif.Photo.DateTimeDigitized {exif_str}",
                    "-M", f"set Exif.Image.DateTime {exif_str}",
                    str(path),
                ],
                check=False,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
    elif suffix == ".mp4" and ffmpeg_bin:
        tmp_out = path.with_suffix(".tmp.mp4")
        iso_utc = dt.strftime("%Y-%m-%dT%H:%M:%SZ")
        res = subprocess.run(
            [
                ffmpeg_bin,
                "-y",
                "-v",
                "error",
                "-i",
                str(path),
                "-c",
                "copy",
                "-metadata",
                f"creation_time={iso_utc}",
                str(tmp_out),
            ],
            check=False,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        if res.returncode == 0 and tmp_out.exists() and tmp_out.stat().st_size > 0:
            tmp_out.replace(path)
        else:
            tmp_out.unlink(missing_ok=True)

    ts = dt.timestamp()
    os.utime(path, (ts, ts))


def download_bytes(url: str, limit: int, timeout: int = 25) -> bytes | None:
    """Fetch url, reading at most limit bytes; None if the body is larger than limit."""
    req = urllib.request.Request(url, headers={"User-Agent": USER_AGENT})
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        if resp.status != 200:
            raise urllib.error.HTTPError(url, resp.status, "Non-200 response", resp.headers, None)
        data = resp.read(limit + 1)
        return data if len(data) <= limit else None


def download_with_retry(url: str, limit: int, timeout: int = 25, attempts: int = 4) -> bytes | None:
    """Fetch url, retrying transient failures; None means missing or oversized (permanent)."""
    for attempt in range(attempts):
        try:
            return download_bytes(url, limit, timeout=timeout)
        except urllib.error.HTTPError as exc:
            if exc.code != 429 and exc.code < 500:
                return None
            if attempt + 1 == attempts:
                raise
        except (urllib.error.URLError, TimeoutError):
            if attempt + 1 == attempts:
                raise
        time.sleep(2 ** attempt)
    return None


def write_atomic(dest: Path, data: bytes) -> None:
    """Replace dest only after a complete write, so an interrupted run never leaves a partial file."""
    tmp = dest.with_name(dest.name + ".part")
    tmp.write_bytes(data)
    tmp.replace(dest)


def slot_candidates(candidate_ids: list[int], slot_index: int, slot_count: int) -> list[int]:
    """Picsum IDs a slot may use, in order, independent of download timing.

    The slot's own disjoint stride comes first. If every one of those is missing, the slot falls
    back to the rest of the shuffled list, rotated by slot index, so no slot can run dry; that rare
    fallback may repeat another slot's photo, which is harmless for test data.
    """
    own = candidate_ids[slot_index::slot_count]
    rotated = candidate_ids[slot_index:] + candidate_ids[:slot_index]
    taken = set(own)
    return own + [pid for pid in rotated if pid not in taken]


# Bounds network work when Picsum fails permanently (e.g. HTTP 403 for every ID): each slot tries
# at most MAX_TRIES_PER_SLOT IDs and the run gives up after MAX_SKIPPED_IDS bad IDs in total.
MAX_TRIES_PER_SLOT = 8
MAX_SKIPPED_IDS = 200

GENERATED_PATTERNS = ("IMG_*.jpg", "Screenshot_*.png", "VID_*.mp4", "*.part")
SEED_MARKER = ".ente-test-library-seed"


def claim_out_dir(out_dir: Path, seed: int, force: bool) -> bool:
    """Make out_dir hold only this seed's files; False if it holds another seed's and not force.

    Filenames come from the seed's plan, so files from another seed (or from an unmarked older
    run) would be reused for the wrong slots or left over beside the new plan.
    """
    marker = out_dir / SEED_MARKER
    try:
        recorded: int | None = int(marker.read_text().strip())
    except (FileNotFoundError, ValueError):
        recorded = None
    manifest = out_dir / "manifest.json"
    if recorded == seed:
        # A rerun may change files, so the manifest stops vouching for them before work starts;
        # it is rewritten only after the whole library validates again.
        manifest.unlink(missing_ok=True)
        return True
    generated = [p for album in ALBUMS for pattern in GENERATED_PATTERNS for p in (out_dir / album).glob(pattern)]
    if generated and not force:
        print(
            f"ERROR: {out_dir} holds {len(generated)} files from seed {recorded if recorded is not None else 'unknown'}; "
            "use another --out-dir or pass --force to delete them",
            file=sys.stderr,
        )
        return False  # refused: the existing library and its manifest stay untouched
    manifest.unlink(missing_ok=True)
    for path in generated:
        path.unlink()
    write_atomic(marker, f"{seed}\n".encode())
    return True


def is_valid_jpeg(data: bytes) -> bool:
    return len(data) > 4096 and data[:2] == b"\xff\xd8" and b"\xff\xd9" in data[-32:]


def is_valid_mp4(data: bytes) -> bool:
    return len(data) > 4096 and len(data) <= MAX_VIDEO_BYTES and b"ftyp" in data[:64]


def encode_png(width: int, height: int, rows: list[bytes]) -> bytes:
    """Encode RGB scanlines (each len = width * 3) as a valid PNG using stdlib zlib."""
    def chunk(tag: bytes, payload: bytes) -> bytes:
        return struct.pack(">I", len(payload)) + tag + payload + struct.pack(">I", zlib.crc32(tag + payload) & 0xFFFFFFFF)

    raw = b"".join(b"\x00" + row for row in rows)
    ihdr = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", ihdr)
        + chunk(b"IDAT", zlib.compress(raw, level=6))
        + chunk(b"IEND", b"")
    )


def render_ui_screenshot(theme: str, width: int, height: int) -> bytes:
    """Render a crisp deterministic desktop/mobile UI screenshot PNG via stdlib."""
    if theme == "dark_gallery":
        bg = (16, 17, 20)
        bar = (27, 29, 34)
        card_palette = [(42, 74, 62), (48, 60, 82), (76, 56, 68), (58, 72, 48)]
        accent = (29, 185, 84)
    elif theme == "light_settings":
        bg = (244, 245, 247)
        bar = (255, 255, 255)
        card_palette = [(226, 232, 240), (219, 234, 254), (220, 252, 231), (254, 243, 199)]
        accent = (29, 185, 84)
    else:
        bg = (12, 12, 14)
        bar = (24, 24, 28)
        card_palette = [(52, 68, 92), (82, 64, 54), (44, 82, 68), (74, 58, 86)]
        accent = (29, 185, 84)

    # Build RGB bytearray canvas and paint crisp UI regions quickly by row slicing.
    row_bg = bytes(bg) * width
    canvas = [bytearray(row_bg) for _ in range(height)]

    def fill_rect(x0: int, y0: int, x1: int, y1: int, color: tuple[int, int, int]) -> None:
        x0 = max(0, x0)
        y0 = max(0, y0)
        x1 = min(width, x1)
        y1 = min(height, y1)
        if x0 >= x1 or y0 >= y1:
            return
        seg = bytes(color) * (x1 - x0)
        s0, s1 = x0 * 3, x1 * 3
        for y in range(y0, y1):
            canvas[y][s0:s1] = seg

    # Top bar & window dots
    top_h = 56 if width >= 1200 else 96
    fill_rect(0, 0, width, top_h, bar)
    fill_rect(20, 20, 32, 32, (239, 68, 68))
    fill_rect(40, 20, 52, 32, (245, 158, 11))
    fill_rect(60, 20, 72, 32, (34, 197, 94))
    fill_rect(width - 140, 14, width - 24, top_h - 14, accent)

    # Optional sidebar on desktop layouts
    content_x = 0
    if width >= 1200:
        side_w = 220
        fill_rect(0, top_h + 1, side_w, height, bar)
        for i in range(6):
            y = top_h + 28 + i * 44
            c = accent if i == 0 else (90, 96, 108) if theme != "light_settings" else (203, 213, 225)
            fill_rect(20, y, side_w - 24, y + 28, c)
        content_x = side_w + 24
    else:
        content_x = 24

    # Grid of thumbnail cards / settings panels
    cols = 4 if width >= 1200 else 3
    gap = 12
    avail_w = width - content_x - 24
    tile_w = (avail_w - gap * (cols - 1)) // cols
    tile_h = tile_w if width >= 1200 else int(tile_w * 1.15)
    y = top_h + 28
    idx = 0
    while y + 40 < height - 24:
        # Date header bar
        fill_rect(content_x, y, content_x + 180, y + 18, (148, 163, 184))
        y += 30
        for row_idx in range(2):
            if y + tile_h >= height - 24:
                break
            for col in range(cols):
                x0 = content_x + col * (tile_w + gap)
                color = card_palette[(idx + row_idx + col) % len(card_palette)]
                fill_rect(x0, y, x0 + tile_w, y + tile_h, color)
                # Subtle inner photo horizon band to look distinct
                fill_rect(x0 + 8, y + tile_h // 2, x0 + tile_w - 8, y + tile_h - 8, tuple(max(0, c - 14) for c in color))
                idx += 1
            y += tile_h + gap
        y += 18

    return encode_png(width, height, [bytes(r) for r in canvas])


def main() -> int:
    parser = argparse.ArgumentParser(description="Build realistic Ente Photos test library.")
    parser.add_argument("--out-dir", type=Path, default=DEFAULT_OUT_DIR, help="Output directory (default: ~/.cache/ente-test-library)")
    parser.add_argument("--workers", type=int, default=8, help="Concurrent download workers")
    parser.add_argument("--seed", type=int, default=20261201, help="Deterministic seed")
    parser.add_argument("--force", action="store_true", help="Delete files generated with a different seed in --out-dir")
    parser.add_argument("--dry-run", action="store_true", help="Print the slot plan and picsum candidates; no network or writes")
    args = parser.parse_args()

    plan = build_photo_plan(seed=args.seed)
    rng = random.Random(args.seed + 1)
    candidate_ids = list(range(0, 1085))
    rng.shuffle(candidate_ids)

    if args.dry_run:
        for slot in plan:
            ids = slot_candidates(candidate_ids, slot.index, len(plan))
            print(f"{slot.album}/{slot.filename} {slot.width}x{slot.height} {slot.captured_at} ids={ids}")
        return 0

    out_dir: Path = args.out_dir.expanduser().resolve()
    out_dir.mkdir(parents=True, exist_ok=True)
    for album in ALBUMS:
        (out_dir / album).mkdir(parents=True, exist_ok=True)
    if not claim_out_dir(out_dir, args.seed, args.force):
        return 2

    exif_tool = shutil.which("exiftool")
    exiv2_bin = shutil.which("exiv2")
    ffmpeg_bin = shutil.which("ffmpeg")
    print(f"Tools: exiftool={exif_tool} exiv2={exiv2_bin} ffmpeg={ffmpeg_bin}")

    skipped_lock = threading.Lock()
    skipped_ids: list[int] = []

    def fetch_photo(slot: PhotoSlot) -> int:
        """Fill one slot from its own candidate IDs, so the same seed always yields the same photos."""
        dest = out_dir / slot.album / slot.filename
        if dest.exists():
            data = dest.read_bytes()
            if is_valid_jpeg(data):
                set_media_timestamps(dest, slot.captured_at, exif_tool, exiv2_bin, ffmpeg_bin)
                return len(data)

        # Transient errors retry the same ID (inside download_with_retry); only a permanently
        # missing or invalid image moves on to the slot's next candidate.
        for pid in slot_candidates(candidate_ids, slot.index, len(plan))[:MAX_TRIES_PER_SLOT]:
            with skipped_lock:
                if len(skipped_ids) >= MAX_SKIPPED_IDS:
                    raise RuntimeError(f"gave up: {len(skipped_ids)} picsum IDs unusable; is picsum.photos reachable?")
            url = f"https://picsum.photos/id/{pid}/{slot.width}/{slot.height}.jpg"
            data = download_with_retry(url, MAX_PHOTO_BYTES)
            if data is None or not is_valid_jpeg(data):
                with skipped_lock:
                    skipped_ids.append(pid)
                continue
            write_atomic(dest, data)
            set_media_timestamps(dest, slot.captured_at, exif_tool, exiv2_bin, ffmpeg_bin)
            return len(data)
        raise RuntimeError(f"no usable picsum ID for {slot.filename}")

    print(f"Downloading/verifying {len(plan)} photos into {out_dir}...")
    t0 = time.monotonic()
    photo_bytes = 0
    photos_ok = 0
    with concurrent.futures.ThreadPoolExecutor(max_workers=args.workers) as pool:
        futures = [pool.submit(fetch_photo, slot) for slot in plan]
        for done_count, fut in enumerate(concurrent.futures.as_completed(futures), 1):
            try:
                photo_bytes += fut.result()
                photos_ok += 1
            except Exception as exc:
                print(f"WARN: photo failed: {exc}")
            if done_count % 50 == 0 or done_count == len(plan):
                print(f"  photos: {done_count}/{len(plan)} ({photo_bytes / (1024 * 1024):.1f} MiB)")

    # Generate 3 deterministic PNG screenshots
    screenshot_bytes = 0
    for idx, (theme, w, h, album, dt) in enumerate(SCREENSHOT_SPECS, 1):
        fname = f"Screenshot_{dt.strftime('%Y%m%d')}_{idx:03d}.png"
        dest = out_dir / album / fname
        # Cheap and deterministic: always regenerate, so an interrupted earlier write is never reused.
        write_atomic(dest, render_ui_screenshot(theme, w, h))
        set_media_timestamps(dest, dt, exif_tool, exiv2_bin, ffmpeg_bin)
        screenshot_bytes += dest.stat().st_size

    # Download 3 short free sample MP4 videos
    video_bytes = 0
    downloaded_videos = 0
    for idx, (url, album, dt) in enumerate(VIDEO_SPECS, 1):
        fname = f"VID_{dt.strftime('%Y%m%d')}_{idx:03d}.mp4"
        dest = out_dir / album / fname
        if dest.exists() and is_valid_mp4(dest.read_bytes()):
            set_media_timestamps(dest, dt, exif_tool, exiv2_bin, ffmpeg_bin)
            video_bytes += dest.stat().st_size
            downloaded_videos += 1
            continue
        try:
            data = download_with_retry(url, MAX_VIDEO_BYTES, timeout=45)
            if data is not None and is_valid_mp4(data):
                write_atomic(dest, data)
                set_media_timestamps(dest, dt, exif_tool, exiv2_bin, ffmpeg_bin)
                video_bytes += dest.stat().st_size
                downloaded_videos += 1
            else:
                print(f"WARN: Skipping missing/invalid/oversized video from {url}")
        except Exception as exc:
            print(f"WARN: Skipping unavailable video {url}: {exc}")

    # Summarize results and verify <= 700 MiB budget
    album_counts: dict[str, dict[str, int]] = {}
    total_bytes = 0
    all_dates: list[datetime] = []
    for slot in plan:
        all_dates.append(slot.captured_at)
    for _, _, _, _, dt in SCREENSHOT_SPECS:
        all_dates.append(dt)
    for _, _, dt in VIDEO_SPECS:
        all_dates.append(dt)

    for album in ALBUMS:
        files = sorted(f for f in (out_dir / album).iterdir() if not f.name.endswith(".part"))
        sz = sum(f.stat().st_size for f in files if f.is_file())
        total_bytes += sz
        album_counts[album] = {
            "files": len(files),
            "bytes": sz,
        }

    elapsed = time.monotonic() - t0
    summary = {
        "out_dir": str(out_dir),
        "seed": args.seed,
        "photos": photos_ok,
        "videos": downloaded_videos,
        "screenshots": len(SCREENSHOT_SPECS),
        "total_files": photos_ok + downloaded_videos + len(SCREENSHOT_SPECS),
        "total_bytes": total_bytes,
        "total_mib": round(total_bytes / (1024 * 1024), 2),
        "date_min": min(all_dates).strftime("%Y-%m-%d %H:%M:%S"),
        "date_max": max(all_dates).strftime("%Y-%m-%d %H:%M:%S"),
        "albums": album_counts,
        "skipped_picsum_ids": len(skipped_ids),
        "elapsed_seconds": round(elapsed, 2),
    }

    print(json.dumps(summary, indent=2))

    status = 0
    if total_bytes > MAX_TOTAL_BYTES:
        print(f"ERROR: Total size {total_bytes} exceeds 700 MiB limit", file=sys.stderr)
        status = 1
    if photos_ok < len(plan) or downloaded_videos < len(VIDEO_SPECS):
        print(
            f"ERROR: incomplete library: {photos_ok}/{len(plan)} photos, "
            f"{downloaded_videos}/{len(VIDEO_SPECS)} videos; rerun to resume",
            file=sys.stderr,
        )
        status = 1
    # The manifest describes a complete, in-budget library only; it lives beside the albums so
    # separate output directories never share one, and is replaced in a single rename.
    manifest_path = out_dir / "manifest.json"
    if status == 0:
        write_atomic(manifest_path, (json.dumps(summary, indent=2) + "\n").encode())
    else:
        manifest_path.unlink(missing_ok=True)
    return status


if __name__ == "__main__":
    raise SystemExit(main())
