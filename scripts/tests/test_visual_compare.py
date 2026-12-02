"""Fixture tests for scripts/visual_compare.py (no network, no clock, stdlib only).

The helpers below are an independent minimal PNG codec, not the implementation's:
the writer emits only filter-0 RGBA, and the reader accepts only filter-0 RGBA and
asserts that contract, so the diff images the implementation writes are verified by
other code. The filtered-input fixture pins Sub/Average/Paeth decoding against
hand-computed scanlines (cross-checked with Pillow, not committed).
"""
import struct
import subprocess
import sys
import tempfile
import unittest
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
COMPARE = ROOT / "scripts" / "visual_compare.py"
SIGNATURE = b"\x89PNG\r\n\x1a\n"


def write_png(path, width, pixels):
    """Write filter-0 RGBA8 pixels (a list of height rows of (r, g, b, a) tuples)."""
    height = len(pixels)
    ihdr = struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)
    body = b"".join(b"\x00" + b"".join(bytes(px) for px in row) for row in pixels)

    def chunk(ctype, payload):
        return struct.pack(">I", len(payload)) + ctype + payload + struct.pack(">I", zlib.crc32(ctype + payload) & 0xFFFFFFFF)

    path.write_bytes(
        SIGNATURE + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(body, 9)) + chunk(b"IEND", b"")
    )


def read_png_unfiltered(path):
    """Decode a filter-0 RGBA8 PNG to (width, height, rows); anything else raises."""
    data = path.read_bytes()
    assert data[:8] == SIGNATURE, "bad signature"
    pos, width, height, colour, raw = 8, None, None, None, bytearray()
    while pos < len(data):
        (length,) = struct.unpack(">I", data[pos:pos + 4])
        ctype = data[pos + 4:pos + 8]
        payload = data[pos + 8:pos + 8 + length]
        if ctype == b"IHDR":
            width, height, depth, colour, _, _, _ = struct.unpack(">IIBBBBB", payload)
            assert (depth, colour) == (8, 6), "test reader needs 8-bit RGBA"
        elif ctype == b"IDAT":
            raw += payload
        elif ctype == b"IEND":
            break
        pos += 8 + length + 4
    stream = zlib.decompress(bytes(raw))
    stride = width * 4
    assert len(stream) == height * (stride + 1), "bad IDAT size"
    rows = []
    for y in range(height):
        row = stream[y * (stride + 1):(y + 1) * (stride + 1)]
        assert row[0] == 0, "test reader needs filter type 0"
        rows.append([tuple(row[1 + x * 4:1 + x * 4 + 4]) for x in range(width)])
    return width, height, rows


def filtered_rgb_fixture():
    """A 3x2 RGB PNG using Sub, Average and Paeth rows, with expected pixels.

    Filtered scanlines (filter byte first) and reconstructions were computed by
    hand from the PNG spec and cross-checked against Pillow's decoder.
    """
    filtered = bytes([
        1, 100, 10, 200, 206, 50, 126, 206, 195, 58,
        3, 60, 15, 110, 236, 30, 196, 236, 88, 26,
        4, 146, 236, 46, 255, 185, 255, 129, 65, 33,
    ])
    expected = [
        [(100, 10, 200, 255), (50, 60, 70, 255), (0, 255, 128, 255)],
        [(110, 20, 210, 255), (60, 70, 80, 255), (10, 250, 130, 255)],
        [(0, 0, 0, 255), (255, 255, 255, 255), (128, 64, 32, 255)],
    ]
    ihdr = struct.pack(">IIBBBBB", 3, 3, 8, 2, 0, 0, 0)

    def chunk(ctype, payload):
        return struct.pack(">I", len(payload)) + ctype + payload + struct.pack(">I", zlib.crc32(ctype + payload) & 0xFFFFFFFF)

    return (
        SIGNATURE + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(bytes(filtered), 9)) + chunk(b"IEND", b""),
        expected,
    )


def solid(width, height, colour):
    return [[colour] * width for _ in range(height)]


def insert_chunk(raw, ctype, payload):
    """Return raw PNG bytes with a new chunk inserted before the first IDAT."""
    pos = 8
    while True:
        (length,) = struct.unpack(">I", raw[pos:pos + 4])
        if raw[pos + 4:pos + 8] == b"IDAT":
            chunk = struct.pack(">I", len(payload)) + ctype + payload + struct.pack(">I", zlib.crc32(ctype + payload) & 0xFFFFFFFF)
            return raw[:pos] + chunk + raw[pos:]
        pos += 8 + length + 4


class VisualCompareTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.base = self.root / "baselines"
        self.actual = self.root / "actual"
        self.diffs = self.root / "diffs"
        self.base.mkdir()
        self.actual.mkdir()

    def run_compare(self, *extra):
        return subprocess.run(
            [sys.executable, "-I", str(COMPARE), "--baselines", str(self.base),
             "--actual", str(self.actual), "--diffs", str(self.diffs), *extra],
            capture_output=True, text=True)

    def test_identical_renders_pass_and_write_no_diff(self):
        write_png(self.base / "a.png", 8, solid(8, 8, (10, 20, 30, 255)))
        write_png(self.actual / "a.png", 8, solid(8, 8, (10, 20, 30, 255)))
        result = self.run_compare("--downscale", "1")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("all 1 scene(s) match", result.stdout)
        self.assertEqual(list(self.diffs.iterdir()), [])

    def test_render_without_baseline_fails(self):
        write_png(self.base / "a.png", 8, solid(8, 8, (10, 20, 30, 255)))
        write_png(self.actual / "a.png", 8, solid(8, 8, (10, 20, 30, 255)))
        write_png(self.actual / "stray.png", 8, solid(8, 8, (0, 0, 0, 255)))
        result = self.run_compare("--downscale", "1")
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertIn("stray.png: FAIL (render has no baseline)", result.stdout)
        self.assertIn("1 of 2 scene(s) regressed", result.stderr)

    def test_trns_chunk_is_rejected(self):
        write_png(self.base / "a.png", 4, solid(4, 4, (1, 2, 3, 255)))
        raw = (self.base / "a.png").read_bytes()
        (self.base / "a.png").write_bytes(insert_chunk(raw, b"tRNS", b"\x00\x01\x02\x03\x04\x05"))
        write_png(self.actual / "a.png", 4, solid(4, 4, (1, 2, 3, 255)))
        result = self.run_compare("--downscale", "1")
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertIn("a.png: FAIL (unreadable baseline: tRNS", result.stdout)

    def test_noise_within_tolerance_and_ratio_passes(self):
        base = solid(100, 100, (10, 20, 30, 255))
        write_png(self.base / "a.png", 100, base)
        noisy = [row[:] for row in base]
        for y in range(100):  # every pixel shifts, but within tolerance
            for x in range(100):
                noisy[y][x] = (13, 17, 33, 255)
        noisy[0][0] = (200, 20, 30, 255)  # one loud pixel, far under the ratio
        write_png(self.actual / "a.png", 100, noisy)
        result = self.run_compare("--tolerance", "8", "--max-ratio", "0.001", "--downscale", "1")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(list(self.diffs.iterdir()), [])

    def test_moved_block_fails_and_paints_the_diff_red(self):
        # Scaled comparison (the CI path): the 20x20 blocks become 4x4, and the old
        # plus new positions still fail far above the ratio.
        dark, light = (20, 20, 24, 255), (240, 240, 235, 255)
        base = solid(20, 20, dark)
        for y in range(2, 6):
            for x in range(2, 6):
                base[y][x] = light
        moved = solid(100, 100, dark)
        for y in range(50, 70):
            for x in range(50, 70):
                moved[y][x] = light
        write_png(self.base / "scene.png", 20, base)
        write_png(self.actual / "scene.png", 100, moved)
        result = self.run_compare("--tolerance", "8", "--max-ratio", "0.001", "--downscale", "5")
        self.assertEqual(result.returncode, 1)
        self.assertIn("32/400", result.stdout)  # old + new block positions
        diff = self.diffs / "scene.png"
        self.assertTrue(diff.is_file())
        width, height, rows = read_png_unfiltered(diff)
        self.assertEqual((width, height), (20, 20))
        red = (255, 0, 0, 255)
        self.assertEqual(rows[2][2], red)  # block's old home differs
        self.assertEqual(rows[5][5], red)  # old block's far corner differs
        self.assertEqual(rows[10][10], red)  # block's new home differs
        self.assertEqual(rows[13][13], red)  # new block's far corner differs
        self.assertEqual(rows[0][0], dark)  # untouched pixels keep the render
        self.assertEqual(rows[8][8], dark)  # between the blocks, untouched
        self.assertEqual(rows[14][14], dark)  # just outside the new block
        painted = sum(px == red for row in rows for px in row)
        self.assertEqual(painted, 32)

    def test_size_change_fails_without_a_diff(self):
        write_png(self.base / "a.png", 8, solid(8, 8, (1, 2, 3, 255)))
        write_png(self.actual / "a.png", 9, solid(9, 9, (1, 2, 3, 255)))
        result = self.run_compare("--downscale", "1")
        self.assertEqual(result.returncode, 1)
        self.assertIn("scaled size 9x9, baseline 8x8", result.stdout)
        self.assertEqual(list(self.diffs.iterdir()), [])

    def test_missing_and_corrupt_inputs_fail_closed(self):
        write_png(self.base / "gone.png", 4, solid(4, 4, (1, 2, 3, 255)))
        (self.base / "junk.png").write_bytes(b"definitely not a png")
        write_png(self.actual / "junk.png", 4, solid(4, 4, (1, 2, 3, 255)))
        result = self.run_compare("--downscale", "1")
        self.assertEqual(result.returncode, 1)
        self.assertIn("gone.png: FAIL (no render", result.stdout)
        self.assertIn("junk.png: FAIL (unreadable baseline", result.stdout)

    def test_non_divisible_render_fails_loudly(self):
        write_png(self.base / "a.png", 2, solid(2, 2, (1, 2, 3, 255)))
        write_png(self.actual / "a.png", 3, solid(3, 3, (1, 2, 3, 255)))
        result = self.run_compare("--downscale", "2")
        self.assertEqual(result.returncode, 1)
        self.assertIn("a.png: FAIL (unreadable render: 3x3 is not divisible by 2)", result.stdout)

    def test_empty_baselines_refuse_an_empty_pass(self):
        result = self.run_compare()
        self.assertEqual(result.returncode, 1)
        self.assertIn("no baseline PNGs", result.stderr)

    def test_sub_average_and_paeth_rows_decode_to_expected_pixels(self):
        raw, expected = filtered_rgb_fixture()
        (self.base / "filters.png").write_bytes(raw)
        write_png(self.actual / "filters.png", 3, expected)
        self.assertEqual(self.run_compare("--downscale", "1").returncode, 0)
        # Both directions: the filter-0 file must also match as the baseline.
        (self.base / "filters.png").write_bytes(raw)
        write_png(self.base / "plain.png", 3, expected)
        (self.actual / "filters.png").unlink()
        (self.actual / "plain.png").write_bytes(raw)
        result = self.run_compare("--downscale", "1")
        self.assertEqual(result.returncode, 1, result.stdout)  # filters.png now missing
        self.assertIn("plain.png: OK", result.stdout)

    def run_prepare(self, src, dst, *extra):
        return subprocess.run(
            [sys.executable, "-I", str(COMPARE), "--prepare",
             "--src", str(src), "--dst", str(dst), *extra],
            capture_output=True, text=True)

    def test_prepare_writes_exact_box_averages(self):
        renders = self.root / "renders"
        renders.mkdir()
        write_png(renders / "q.png", 4, [
            [(0, 0, 0, 255), (4, 8, 12, 255), (100, 110, 120, 255), (100, 110, 120, 255)],
            [(8, 16, 24, 255), (12, 24, 36, 255), (100, 110, 120, 255), (100, 110, 120, 255)],
            [(255, 255, 255, 255), (255, 255, 255, 255), (1, 2, 3, 4), (5, 6, 7, 8)],
            [(255, 255, 255, 255), (254, 254, 254, 255), (9, 10, 11, 12), (13, 14, 15, 16)],
        ])
        out = self.root / "out"
        result = self.run_prepare(renders, out, "--downscale", "2")
        self.assertEqual(result.returncode, 0, result.stderr)
        width, height, rows = read_png_unfiltered(out / "q.png")
        self.assertEqual((width, height), (2, 2))
        self.assertEqual(rows, [
            [(6, 12, 18, 255), (100, 110, 120, 255)],
            [(254, 254, 254, 255), (7, 8, 9, 10)],  # 1019 // 4 floors
        ])

    def test_prepare_rejects_empty_and_non_divisible_input(self):
        renders = self.root / "renders"
        renders.mkdir()
        self.assertEqual(self.run_prepare(renders, self.root / "o1").returncode, 1)
        write_png(renders / "odd.png", 3, solid(3, 3, (1, 2, 3, 255)))
        result = self.run_prepare(renders, self.root / "o2", "--downscale", "2")
        self.assertEqual(result.returncode, 1)
        self.assertIn("odd.png: FAIL (3x3 is not divisible by 2)", result.stdout)

    def test_prepare_then_compare_roundtrip_passes(self):
        renders = self.root / "renders"
        renders.mkdir()
        write_png(renders / "scene.png", 20, solid(20, 20, (90, 100, 110, 255)))
        out = self.root / "out"
        self.assertEqual(self.run_prepare(renders, out).returncode, 0)
        width, height, _ = read_png_unfiltered(out / "scene.png")
        self.assertEqual((width, height), (2, 2))  # default downscale is 10
        check = subprocess.run(
            [sys.executable, "-I", str(COMPARE), "--baselines", str(out),
             "--actual", str(renders), "--diffs", str(self.diffs)],
            capture_output=True, text=True)
        self.assertEqual(check.returncode, 0, check.stdout)


if __name__ == "__main__":
    unittest.main()
