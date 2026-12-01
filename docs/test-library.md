# Ente Photos Test Library Manifest

Populated the empty dedicated Ente Photos test account (credentials location: `~/.config/ente-rune/env`, mode `0600`) so `ente-rune` and the official Ente Electron/web clients can be tested and benchmarked against the same dataset.

- **Upload date:** 2026-12-01
- **Total items:** 406 (`400` JPEG photos, `3` MP4 videos, `3` PNG screenshots)
- **Total size:** `267,849,283` bytes (`255.44 MiB` / `267.85 MB`, well under the 700 MB cap)
- **Date range:** `2016-01-09 07:30:14` to `2026-11-21 17:35:28`
- **Upload failures / skipped:** `0` failed, `0` skipped

## Album Breakdown

| Album | Photos | Videos | Screenshots | Total Items | Size (Bytes) | Size (MiB) |
|---|---:|---:|---:|---:|---:|---:|
| `Camera` | 200 | 3 | 0 | 203 | 141,111,677 | 134.57 |
| `Travel` | 120 | 0 | 0 | 120 | 76,616,670 | 73.07 |
| `Family` | 80 | 0 | 0 | 80 | 50,031,312 | 47.71 |
| `Screenshots` | 0 | 0 | 3 | 3 | 89,624 | 0.09 |
| **Total** | **400** | **3** | **3** | **406** | **267,849,283** | **255.44** |

> Note: Items from the `Camera` folder were uploaded into a dedicated `"Camera"` album (rather than `Uncategorized`) so every folder maps 1:1 to a named album.

## Generation & Sources

Generated reproducibly via [`scripts/make-test-library.py`](../scripts/make-test-library.py) (Python 3 stdlib, deterministic seed `20261201`, idempotent):

```bash
python3 scripts/make-test-library.py
# Outputs to ~/.cache/ente-test-library by default (pass --out-dir to override)
python3 scripts/make-test-library.py --dry-run   # print each slot's file, size and picsum candidates
```

Each photo slot draws only from its own fixed picsum candidate list, so the same seed gives the same
photos regardless of download order; transient errors retry the same ID. The script exits non-zero
when any photo or video is missing (rerun to resume), refuses an `--out-dir` holding another seed's
files unless `--force` deletes them, and writes `manifest.json` inside `--out-dir` only for a
complete, in-budget library. The account above was uploaded from an earlier, timing-dependent
version of the script, so a fresh run can pick different picsum images for some slots.

1. **Real photos (`400` JPEGs, `IMG_<YYYYMMDD>_<NNN>.jpg`):**
   - Source: `https://picsum.photos/id/<id>/<w>/<h>.jpg` sampled across shuffled IDs `0..1084` (34 HTTP 404/invalid responses skipped automatically).
   - Mixed resolutions:
     - `180` high-res landscape (`3600x2400`, `4000x3000`, `3200x2133`, `3840x2560`)
     - `120` high-res portrait (`2400x3600`, `3000x4000`, `2133x3200`, `2560x3840`)
     - `84` 1080p tier (`1920x1080`, `1080x1920`, `1080x1080`, `1440x1080`, `1080x1350`)
     - `16` panoramas (`5000x1250`, `4800x1200`, `4000x1000`; `picsum.photos` caps dimensions at `5000px` and returns HTTP 400 `"Invalid size"` for `6000x1500`)
2. **Short videos (`3` MP4s in `Camera`, `VID_<YYYYMMDD>_<NNN>.mp4`, ≤ 5 MB each):**
   - Source: `https://test-videos.co.uk/vids/{bigbuckbunny,jellyfish,sintel}/mp4/h264/360/*_360_10s_1MB.mp4` (`~1 MB` each, 10s H.264).
3. **PNG screenshots (`3` PNGs in `Screenshots`, `Screenshot_<YYYYMMDD>_<NNN>.png`):**
   - Deterministic stdlib-rendered UI layouts (`1440x900` dark gallery, `1280x800` light settings, `1080x1920` mobile timeline).
4. **Timestamps & EXIF:**
   - Year weights ramp from `12` in 2016 up to `65`/year in 2025–2026 (`≤ 2026-11-28`), every file given a unique second-level timestamp.
   - Six same-day bursts (`12`–`18` photos/day) exercise timeline date grouping: `2019-07-14` (12, Travel), `2022-10-03` (15, Family), `2024-08-19` (18, Travel), `2025-12-25` (14, Family), `2026-06-21` (16, Camera), `2026-10-12` (12, Travel).
   - `exiftool` was not installed, so EXIF `DateTimeOriginal` / `DateTimeDigitized` / `Image.DateTime` were written with `exiv2` on JPEGs, `creation_time` was written with `ffmpeg -c copy` on MP4s, and file mtimes were set via `os.utime` on all files (which `web.ente.io` uses as fallback creation time).

## Upload Method & Verification

- **Client:** Official Ente web app (`https://web.ente.io` → `https://photos.ente.com/gallery`) driven via `browse` (`~/.local/bin/browse`).
- **Batching:** `browse upload` (`setInputFiles`) rejects directory paths, omits `webkitRelativePath`, requires paths inside `/tmp` (or its temp root), and caps each call at 50 MB. Each folder was therefore staged temporarily in `/tmp/ente-upload-batch` (preserving mtimes) and fed into the web uploader's drag-and-drop file input (`input[type=file][tabindex="-1"]`) in 12 batches of `≤ 28 MiB` / `≤ 45` files, creating/selecting each target album (`Screenshots` × 1, `Travel` × 3, `Family` × 2, `Camera` × 6).
- **Upload duration:** ~22 minutes total active upload time (`1311.25s` across the 11 `Travel`/`Family`/`Camera` batches + ~`6s` for the `Screenshots` batch).
- **Verification in `photos.ente.com`:**
  - `All` view reports `406 memories`.
  - `Albums` view reports `4 albums`: `Camera` (`203 items`), `Travel` (`120 items`), `Family` (`80 items`), `Screenshots` (`3 items`).
  - Timeline scrubber spans `November 2026` (`Sat, Nov 21`) down to `January 2016` (`Sat, Jan 9, 2016`).
- **Browser session:** Left signed in as requested; agent tab closed after verification.
