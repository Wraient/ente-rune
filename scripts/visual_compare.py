#!/usr/bin/env python3
"""Per-pixel PNG comparison for the CI visual-regression gate. Python 3.11+, stdlib only.

Compare mode (default): every `*.png` in --baselines must have a same-named render
in --actual. Renders are box-downscaled by --downscale (exact integer averages; every
CI scene size is a multiple of 10) and compared against the stored baselines: a pixel
differs when any channel differs by more than --tolerance, and a file fails when its
differing-pixel ratio exceeds --max-ratio or the scaled dimensions differ. Each
failure writes a diff PNG (differing pixels in red over the actual render) into
--diffs. Downscaling keeps each committed baseline under 300 KB.
Tolerances are tight because lavapipe is bit-identical run to run (0 differing
pixels at tolerance 0): --tolerance 2 absorbs only the measured ±2 local-GPU
variance, and --max-ratio 0.0002 (0.02%) still catches an 80x80 full-size erasure
(8x8 downscaled pixels, 0.077% of gallery-1920x1080), a full-width 1-px hairline
at +40 (averages to +4 per downscaled pixel, 0.46% of that scene), and a +8
global colour-token shift (100% of pixels); all three pass under the old
tolerance 8 / ratio 0.001 gate.

Prepare mode (--prepare): downscale every `*.png` in --src into --dst. This is how
baselines are (re)generated, locally and in the visual-baselines workflow, so the
scale step can't drift between the two paths.

Exit 0 only when every baseline compared and passed (or every render prepared); any
missing, undecodable, non-divisible or regressed file exits 1. An empty baseline set
also fails: zero comparisons must never read as a pass. An --actual render with no
baseline also fails: a new scene added to render_snapshots.sh without its baseline
must not slip through uncompared (a renamed scene fails twice, once per side).
"""
import argparse
import os
import struct
import sys
import zlib
from concurrent.futures import ProcessPoolExecutor
from pathlib import Path

SIGNATURE = b"\x89PNG\r\n\x1a\n"


def _chunks(data):
    """(type, payload) for each chunk; validates the signature and CRCs."""
    if data[:8] != SIGNATURE:
        raise ValueError("not a PNG (bad signature)")
    pos = 8
    while pos < len(data):
        if pos + 8 > len(data):
            raise ValueError("truncated chunk header")
        (length,) = struct.unpack(">I", data[pos:pos + 4])
        ctype = data[pos + 4:pos + 8]
        end = pos + 8 + length + 4
        if end > len(data):
            raise ValueError(f"truncated {ctype!r} chunk")
        payload = data[pos + 8:pos + 8 + length]
        (want,) = struct.unpack(">I", data[pos + 8 + length:end])
        if zlib.crc32(ctype + payload) & 0xFFFFFFFF != want:
            raise ValueError(f"bad CRC in {ctype!r} chunk")
        yield ctype, payload
        pos = end


def _paeth(a, b, c):
    p = a + b - c
    pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
    if pa <= pb and pa <= pc:
        return a
    return b if pb <= pc else c


def decode_png(data):
    """Decode an 8-bit non-interlaced PNG to (width, height, RGBA bytes).

    Colour types 0 (grey), 2 (RGB) and 6 (RGBA); every filter type 0-4.
    Anything else fails loudly: silently misreading a render would pass or fail
    the gate on garbage.
    """
    width = height = None
    channels = None
    raw = bytearray()
    seen_iend = False
    for ctype, payload in _chunks(data):
        if ctype == b"IHDR":
            if len(payload) != 13:
                raise ValueError("bad IHDR length")
            width, height, depth, colour, comp, filt, interlace = struct.unpack(">IIBBBBB", payload)
            if width == 0 or height == 0:
                raise ValueError(f"bad IHDR dimensions {width}x{height}")
            if depth != 8 or comp != 0 or filt != 0 or interlace != 0:
                raise ValueError(f"unsupported PNG (depth={depth} comp={comp} filt={filt} interlace={interlace})")
            channels = {0: 1, 2: 3, 6: 4}.get(colour)
            if channels is None:
                raise ValueError(f"unsupported colour type {colour}")
        elif ctype == b"tRNS":
            # Transparency for grey/RGB inputs: ignoring it would decode a
            # transparent pixel as opaque and could pass a changed render.
            raise ValueError("tRNS transparency chunk is not supported")
        elif ctype == b"IDAT":
            raw += payload
        elif ctype == b"IEND":
            seen_iend = True
            break
    if width is None:
        raise ValueError("missing IHDR")
    if not seen_iend:
        # A PNG cut off after IDAT still decompresses: without this, a truncated
        # snapshot would compare (and usually pass) instead of failing closed.
        raise ValueError("missing IEND (truncated PNG)")
    try:
        stream = zlib.decompress(bytes(raw))
    except zlib.error as e:
        raise ValueError(f"bad IDAT stream: {e}") from e
    stride = width * channels
    if len(stream) != height * (stride + 1):
        raise ValueError(f"IDAT unpacks to {len(stream)} bytes, want {height * (stride + 1)}")
    out = bytearray(width * height * 4)
    prev = bytearray(stride)
    for y in range(height):
        row = stream[y * (stride + 1):(y + 1) * (stride + 1)]
        ftype, filt = row[0], bytearray(row[1:])
        if ftype == 1:
            for i in range(channels, stride):
                filt[i] = (filt[i] + filt[i - channels]) & 0xFF
        elif ftype == 2:
            for i in range(stride):
                filt[i] = (filt[i] + prev[i]) & 0xFF
        elif ftype == 3:
            for i in range(stride):
                left = filt[i - channels] if i >= channels else 0
                filt[i] = (filt[i] + (left + prev[i]) // 2) & 0xFF
        elif ftype == 4:
            for i in range(stride):
                left = filt[i - channels] if i >= channels else 0
                up_left = prev[i - channels] if i >= channels else 0
                filt[i] = (filt[i] + _paeth(left, prev[i], up_left)) & 0xFF
        elif ftype != 0:
            raise ValueError(f"unknown filter type {ftype} on row {y}")
        prev = filt
        dst = y * width * 4
        if channels == 4:
            out[dst:dst + width * 4] = filt
        elif channels == 3:
            for x in range(width):
                src = x * 3
                out[dst + x * 4:dst + x * 4 + 4] = filt[src:src + 3] + b"\xff"
        else:
            for x in range(width):
                out[dst + x * 4:dst + x * 4 + 4] = bytes((filt[x],) * 3) + b"\xff"
    return width, height, bytes(out)


def encode_png(width, height, rgba):
    """Encode RGBA bytes as an 8-bit PNG (filter type 0 on every row)."""
    ihdr = struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)
    stride = width * 4
    scanlines = b"".join(b"\x00" + rgba[y * stride:(y + 1) * stride] for y in range(height))

    def chunk(ctype, payload):
        return struct.pack(">I", len(payload)) + ctype + payload + struct.pack(">I", zlib.crc32(ctype + payload) & 0xFFFFFFFF)

    return SIGNATURE + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(scanlines, 9)) + chunk(b"IEND", b"")


def downscale_box(width, height, rgba, n):
    """Box-downscale RGBA by integer n (exact per-channel averages).

    Both dimensions must divide evenly: silently cropping a trailing strip would
    leave edge pixels uncompared, so a non-divisible render fails loudly instead.
    """
    if width % n or height % n:
        raise ValueError(f"{width}x{height} is not divisible by {n}")
    sw, sh = width // n, height // n
    stride = width * 4
    area = n * n
    out = bytearray(sw * sh * 4)
    for y in range(sh):
        # Sum the n source rows bytewise first (C-speed zip+sum over tuples),
        # then sum each output pixel's n bytes per channel from the row sums.
        # Same integers as the direct per-pixel loop; just far fewer of them.
        rows = [rgba[(y * n + dy) * stride:(y * n + dy + 1) * stride] for dy in range(n)]
        row_sum = list(map(sum, zip(*rows)))
        dst = y * sw * 4
        for x in range(sw):
            base = x * n * 4
            o = dst + x * 4
            for c in range(4):
                out[o + c] = sum(row_sum[base + c:base + n * 4:4]) // area
    return sw, sh, bytes(out)


def compare(baseline, actual, tolerance):
    """(differing, total) pixels; any channel beyond tolerance marks the pixel."""
    differing = 0
    total = len(baseline) // 4
    for i in range(0, len(baseline), 4):
        for c in range(4):
            if abs(baseline[i + c] - actual[i + c]) > tolerance:
                differing += 1
                break
    return differing, total


def diff_image(baseline, actual, tolerance):
    """The actual render with differing pixels painted red."""
    out = bytearray(actual)
    for i in range(0, len(baseline), 4):
        for c in range(4):
            if abs(baseline[i + c] - actual[i + c]) > tolerance:
                out[i:i + 4] = b"\xff\x00\x00\xff"
                break
    return bytes(out)


def prepare(src, dst, downscale):
    """Downscale every render in src into dst; returns an error string or None."""
    if src is None or dst is None:
        return "--prepare needs --src and --dst"
    renders = sorted(Path(src).glob("*.png"))
    if not renders:
        return f"no render PNGs in {src}; refusing to prepare an empty set"
    out = Path(dst)
    out.mkdir(parents=True, exist_ok=True)
    failures = 0
    for render_path in renders:
        name = render_path.name
        try:
            width, height, pix = decode_png(render_path.read_bytes())
            sw, sh, small = downscale_box(width, height, pix, downscale)
            (out / name).write_bytes(encode_png(sw, sh, small))
        except (OSError, ValueError) as e:
            print(f"{name}: FAIL ({e})")
            failures += 1
            continue
        print(f"{name}: {width}x{height} -> {sw}x{sh}")
    if failures:
        return f"{failures} of {len(renders)} render(s) failed to prepare"
    print(f"prepared {len(renders)} baseline(s) in {dst}")
    return None


def _compare_one(task):
    """Compare one baseline/render pair; returns (line, failed). Top-level so
    ProcessPoolExecutor can pickle it. Prints nothing; the parent prints in
    baseline order, so output is identical to the serial loop."""
    name, base_path, actual_path, diffs, tolerance, max_ratio, downscale = task
    tag = f"{name}:"
    if not Path(actual_path).is_file():
        return f"{tag} FAIL (no render at {actual_path})", True
    try:
        bw, bh, bpix = decode_png(Path(base_path).read_bytes())
    except (OSError, ValueError) as e:
        return f"{tag} FAIL (unreadable baseline: {e})", True
    try:
        aw, ah, apix = decode_png(Path(actual_path).read_bytes())
        aw, ah, apix = downscale_box(aw, ah, apix, downscale)
    except (OSError, ValueError) as e:
        return f"{tag} FAIL (unreadable render: {e})", True
    if (bw, bh) != (aw, ah):
        return f"{tag} FAIL (scaled size {aw}x{ah}, baseline {bw}x{bh})", True
    if bpix == apix:
        return f"{tag} OK (identical, {bw}x{bh})", False
    differing, total = compare(bpix, apix, tolerance)
    ratio = differing / total
    if ratio <= max_ratio:
        return f"{tag} OK ({differing}/{total} = {ratio:.4%} within tolerance)", False
    diff_path = Path(diffs) / name
    try:
        diff_path.write_bytes(encode_png(bw, bh, diff_image(bpix, apix, tolerance)))
    except OSError as e:
        return f"{tag} FAIL ({differing}/{total} = {ratio:.4%}; cannot write {diff_path}: {e})", True
    return f"{tag} FAIL ({differing}/{total} = {ratio:.4%} exceeds {max_ratio:.4%}; diff at {diff_path})", True


def main(argv):
    parser = argparse.ArgumentParser(description="Compare rendered PNGs against golden baselines.")
    parser.add_argument("--prepare", action="store_true",
                        help="downscale renders into baselines instead of comparing")
    parser.add_argument("--src", help="prepare mode: directory of full-size renders")
    parser.add_argument("--dst", help="prepare mode: directory for downscaled baselines")
    parser.add_argument("--baselines", help="directory of golden *.png files")
    parser.add_argument("--actual", help="directory of freshly rendered *.png files")
    parser.add_argument("--diffs", help="directory for failure diff images")
    parser.add_argument("--tolerance", type=int, default=2,
                        help="max per-channel difference still counted as equal (default 2)")
    parser.add_argument("--max-ratio", type=float, default=0.0002,
                        help="max differing-pixel ratio still counted as a pass (default 0.0002)")
    parser.add_argument("--downscale", type=int, default=10,
                        help="integer box-downscale applied to renders before comparing (default 10)")
    args = parser.parse_args(argv)
    if args.downscale < 1:
        return "--downscale must be >= 1"
    if args.prepare:
        return prepare(args.src, args.dst, args.downscale)
    if args.baselines is None or args.actual is None or args.diffs is None:
        return "compare mode needs --baselines, --actual and --diffs"
    if args.tolerance < 0 or args.tolerance > 255:
        return "--tolerance must be 0..255"
    if not 0.0 <= args.max_ratio <= 1.0:
        return "--max-ratio must be 0..1"
    baselines = sorted(Path(args.baselines).glob("*.png"))
    if not baselines:
        return f"no baseline PNGs in {args.baselines}; refusing an empty pass"
    baseline_names = {p.name for p in baselines}
    stray = sorted(p.name for p in Path(args.actual).glob("*.png") if p.name not in baseline_names)
    diffs = Path(args.diffs)
    diffs.mkdir(parents=True, exist_ok=True)
    failures = 0
    for name in stray:
        print(f"{name}: FAIL (render has no baseline)")
        failures += 1
    tasks = [
        (p.name, str(p), str(Path(args.actual) / p.name), str(diffs),
         args.tolerance, args.max_ratio, args.downscale)
        for p in baselines
    ]
    # Scenes are independent; decode+downscale is pure CPU work, so fan out
    # across cores. executor.map preserves baseline order for printing.
    workers = min(len(tasks), os.cpu_count() or 1)
    if workers > 1:
        with ProcessPoolExecutor(max_workers=workers) as pool:
            for line, failed in pool.map(_compare_one, tasks):
                print(line)
                failures += 1 if failed else 0
    else:
        for task in tasks:
            line, failed = _compare_one(task)
            print(line)
            failures += 1 if failed else 0
    if failures:
        return f"{failures} of {len(baselines) + len(stray)} scene(s) regressed"
    print(f"all {len(baselines)} scene(s) match their baselines")
    return None


if __name__ == "__main__":
    error = main(sys.argv[1:])
    if error is not None:
        print(f"visual_compare: {error}", file=sys.stderr)
        sys.exit(1)
