#!/usr/bin/env python3
"""Fixtures for the pinned libvips fetch/verify script.

The literal expectations below are the independent oracle: they come from the
official Electron app at rev 82415edd33928745d9b0ac1b2eccbe6755d7ee7d
(`desktop/scripts/vips.js:6-28`) and the published v8.18.7-1 release metadata,
not from the manifest under test.
"""
from __future__ import annotations

import hashlib
import http.server
import importlib.util
import json
import os
import stat
import subprocess
import sys
import tempfile
import threading
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts" / "fetch-vips.py"
MANIFEST = ROOT / "packaging" / "vips" / "manifest.json"

UPSTREAM_ASSETS = {
    "linux-x86_64": (
        "vips-x64",
        19507632,
        "23080fc90f113d3689d6c50e6e8c1f3f080813242c109d2b720fee002153f034",
    ),
    "linux-aarch64": (
        "vips-arm64",
        18719728,
        "6c8f9c7d33a3995acda6d63e3aed1ddd4fb353217b63a7b17fa73debb0a6b111",
    ),
    "windows-x86_64": (
        "vips-x86_64.exe",
        31219200,
        "91f5b1299b59452cff1762e7f4b1700fc4fd096306af76af1df394238265ff0b",
    ),
}


def load_script():
    spec = importlib.util.spec_from_file_location("fetch_vips", SCRIPT)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def child_env() -> dict[str, str]:
    environment = dict(os.environ)
    environment["no_proxy"] = "127.0.0.1,localhost"
    environment["NO_PROXY"] = "127.0.0.1,localhost"
    return environment


def run(*args: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [sys.executable, "-I", str(SCRIPT), *args],
        capture_output=True,
        text=True,
        timeout=60,
        env=child_env(),
    )


class AssetServer:
    """Serve fixture bytes over loopback HTTP; no external network is used."""

    def __init__(
        self,
        assets: dict[str, bytes],
        declare_length: bool = True,
        stall: threading.Event | None = None,
        redirect_to: str | None = None,
    ):
        outer = self
        self.assets = assets
        self.declare_length = declare_length
        self.stall = stall
        self.redirect_to = redirect_to
        self.requested = threading.Event()

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_GET(self) -> None:  # noqa: N802 - stdlib callback name
                outer.requested.set()
                if outer.redirect_to is not None:
                    self.send_response(302)
                    self.send_header("Location", outer.redirect_to)
                    self.end_headers()
                    return
                if outer.stall is not None:
                    outer.stall.wait(timeout=30)
                body = outer.assets.get(self.path.lstrip("/"))
                if body is None:
                    self.send_error(404)
                    return
                self.send_response(200)
                if outer.declare_length:
                    self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, format: str, *args: object) -> None:
                pass

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)

    def __enter__(self) -> "AssetServer":
        self.thread.start()
        return self

    def __exit__(self, *exc: object) -> None:
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(timeout=10)

    @property
    def url(self) -> str:
        host, port = self.server.server_address
        return f"http://{host}:{port}"


def fixture_manifest(directory: Path, asset: bytes, **overrides: object) -> Path:
    entry = {
        "target": "test-x86_64",
        "os": "linux",
        "arch": "x86_64",
        "name": "vips-test",
        "install_name": "vips",
        "sha256": sha256(asset),
        "size": len(asset),
        "installed_size": len(asset),
    }
    budget = overrides.pop("size_budget_bytes", 10_000_000)
    entry.update(overrides)
    manifest = {
        "schema": 1,
        "package": "libvips",
        "version": "8.18.7",
        "release": "8.18.7-1",
        "license": "LGPL-3.0-or-later",
        "size_budget_bytes": budget,
        "source": "https://example.invalid/v8.18.7-1",
        "notices": "https://example.invalid/notices",
        "upstream_reference": "https://example.invalid/vips.js",
        "assets": [entry],
    }
    path = directory / "manifest.json"
    path.write_text(json.dumps(manifest), encoding="utf-8")
    return path


def common_args(directory: Path, manifest: Path, server: AssetServer | None) -> list[str]:
    args = [
        "--manifest",
        str(manifest),
        "--cache",
        str(directory / "cache"),
        "--out",
        str(directory / "out"),
    ]
    if server is not None:
        args += ["--base-url", server.url]
    return args


class ManifestTests(unittest.TestCase):
    def test_manifest_pins_the_official_release(self) -> None:
        data = json.loads(MANIFEST.read_text(encoding="utf-8"))
        self.assertEqual(data["schema"], 1)
        self.assertEqual(data["package"], "libvips")
        self.assertEqual(data["version"], "8.18.7")
        self.assertEqual(data["release"], "8.18.7-1")
        self.assertEqual(data["license"], "LGPL-3.0-or-later")
        self.assertEqual(data["size_budget_bytes"], 33554432)
        self.assertTrue(data["notices"].startswith("https://"))
        self.assertEqual(
            data["source"],
            "https://github.com/ente/libvips-packaging/releases/download/v8.18.7-1",
        )
        self.assertIn("82415edd33928745d9b0ac1b2eccbe6755d7ee7d", data["upstream_reference"])
        assets = {asset["target"]: asset for asset in data["assets"]}
        self.assertEqual(set(assets), set(UPSTREAM_ASSETS))
        for target, (name, size, digest) in UPSTREAM_ASSETS.items():
            asset = assets[target]
            self.assertEqual(asset["name"], name, target)
            self.assertEqual(asset["size"], size, target)
            self.assertEqual(asset["installed_size"], size, target)
            self.assertEqual(asset["sha256"], digest, target)
            self.assertLessEqual(asset["size"], data["size_budget_bytes"], target)
            self.assertEqual(asset["target"], f"{asset['os']}-{asset['arch']}", target)
            expected_install = "vips.exe" if asset["os"] == "windows" else "vips"
            self.assertEqual(asset["install_name"], expected_install, target)

    def test_script_accepts_the_tracked_manifest(self) -> None:
        module = load_script()
        data = module.load_manifest(MANIFEST)
        self.assertEqual(len(data["assets"]), 3)

    def test_script_rejects_a_tampered_manifest(self) -> None:
        module = load_script()
        data = json.loads(MANIFEST.read_text(encoding="utf-8"))
        data["assets"][0]["sha256"] = "not-a-digest"
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / "manifest.json"
            path.write_text(json.dumps(data), encoding="utf-8")
            with self.assertRaises(module.FetchError):
                module.load_manifest(path)

    def test_script_requires_an_https_source(self) -> None:
        module = load_script()
        data = json.loads(MANIFEST.read_text(encoding="utf-8"))
        data["source"] = data["source"].replace("https://", "http://")
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / "manifest.json"
            path.write_text(json.dumps(data), encoding="utf-8")
            with self.assertRaises(module.FetchError):
                module.load_manifest(path)


class FetchTests(unittest.TestCase):
    def setUp(self) -> None:
        self.temporary = tempfile.TemporaryDirectory()
        self.directory = Path(self.temporary.name)
        self.asset = b"\x7fELF not really a vips build, but pinned byte-for-byte"
        self.server = AssetServer({"vips-test": self.asset})

    def tearDown(self) -> None:
        self.temporary.cleanup()

    def fetch(self, manifest: Path, server: AssetServer | None = None) -> subprocess.CompletedProcess[str]:
        return run("fetch", "--target", "test-x86_64", *common_args(self.directory, manifest, server))

    def test_fetch_verifies_and_installs_the_pinned_helper(self) -> None:
        manifest = fixture_manifest(self.directory, self.asset)
        with self.server:
            result = self.fetch(manifest, self.server)
        self.assertEqual(result.returncode, 0, result.stderr)
        installed = self.directory / "out" / "test-x86_64" / "helpers" / "vips"
        self.assertEqual(installed.read_bytes(), self.asset)
        if os.name == "posix":
            self.assertEqual(stat.S_IMODE(installed.stat().st_mode), 0o744)
        cached = self.directory / "cache" / "vips-test"
        self.assertEqual(cached.read_bytes(), self.asset)

    def test_verify_downloads_into_the_cache_without_installing(self) -> None:
        manifest = fixture_manifest(self.directory, self.asset)
        with self.server:
            result = run("verify", "--target", "test-x86_64", *common_args(self.directory, manifest, self.server))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse((self.directory / "out").exists())
        self.assertEqual((self.directory / "cache" / "vips-test").read_bytes(), self.asset)

    def test_verified_cache_is_reused_without_the_server(self) -> None:
        manifest = fixture_manifest(self.directory, self.asset)
        with self.server:
            self.assertEqual(self.fetch(manifest, self.server).returncode, 0)
        result = self.fetch(manifest)
        self.assertEqual(result.returncode, 0, result.stderr)
        # A corrupted installed copy is repaired from the still-verified cache.
        installed = self.directory / "out" / "test-x86_64" / "helpers" / "vips"
        installed.write_bytes(b"corrupt")
        result = self.fetch(manifest)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(installed.read_bytes(), self.asset)

    def test_corrupt_cache_is_not_installed_and_requires_a_redownload(self) -> None:
        manifest = fixture_manifest(self.directory, self.asset)
        with self.server:
            self.assertEqual(self.fetch(manifest, self.server).returncode, 0)
        cached = self.directory / "cache" / "vips-test"
        cached.write_bytes(b"x" * len(self.asset))
        with AssetServer({}) as server:
            result = self.fetch(manifest, server)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("download failed", result.stderr)
        self.assertEqual((self.directory / "out" / "test-x86_64" / "helpers" / "vips").read_bytes(), self.asset)
        with AssetServer({"vips-test": self.asset}) as server:
            self.assertEqual(self.fetch(manifest, server).returncode, 0)
        self.assertEqual(cached.read_bytes(), self.asset)

    def test_hash_mismatch_refuses_the_install_and_leaves_no_partial_file(self) -> None:
        manifest = fixture_manifest(self.directory, self.asset, sha256="0" * 64)
        with self.server:
            result = self.fetch(manifest, self.server)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("SHA-256", result.stderr)
        self.assertFalse((self.directory / "out").exists())
        self.assertFalse((self.directory / "cache" / "vips-test").exists())
        self.assertEqual(list((self.directory / "cache").glob(".vips-test-*")), [])

    def test_oversized_download_is_refused_while_streaming(self) -> None:
        pinned = len(self.asset) - 1
        manifest = fixture_manifest(self.directory, self.asset, size=pinned, installed_size=pinned)
        with AssetServer({"vips-test": self.asset}, declare_length=False) as server:
            result = self.fetch(manifest, server)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("exceeds pinned size", result.stderr)
        self.assertFalse((self.directory / "cache" / "vips-test").exists())
        self.assertEqual(list((self.directory / "cache").glob(".vips-test-*")), [])

    @unittest.skipUnless(os.name == "posix", "SIGTERM staging cleanup is POSIX-only")
    def test_sigterm_removes_download_staging(self) -> None:
        manifest = fixture_manifest(self.directory, self.asset)
        release = threading.Event()
        cache = self.directory / "cache"
        with AssetServer({"vips-test": self.asset}, stall=release) as server:
            process = subprocess.Popen(
                [sys.executable, "-I", str(SCRIPT), "fetch", "--target", "test-x86_64",
                 *common_args(self.directory, manifest, server)],
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
                env=child_env(),
            )
            if not server.requested.wait(timeout=10):
                process.kill()
                process.wait(timeout=10)
                self.fail("fetch never requested the fixture")
            staging = list(cache.glob(".vips-test-*"))
            self.assertEqual(len(staging), 1, "the request must follow staging creation")
            process.terminate()
            try:
                code = process.wait(timeout=10)
            finally:
                release.set()
        self.assertNotEqual(code, 0)
        self.assertFalse(staging[0].exists())
        self.assertFalse((self.directory / "out" / "test-x86_64" / "helpers" / "vips").exists())

    def test_https_only_redirects_reject_cleartext(self) -> None:
        manifest = fixture_manifest(self.directory, self.asset)
        with AssetServer({"vips-test": self.asset}) as target:
            with AssetServer({}, redirect_to=f"{target.url}/vips-test") as redirect:
                result = self.fetch(manifest, redirect)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("redirect target is not HTTPS", result.stderr)
        self.assertEqual(list((self.directory / "cache").glob(".vips-test-*")), [])

    def test_non_https_base_is_refused(self) -> None:
        manifest = fixture_manifest(self.directory, self.asset)
        result = run(
            "fetch",
            "--target",
            "test-x86_64",
            *common_args(self.directory, manifest, None),
            "--base-url",
            "http://example.com/vips",
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("refusing non-HTTPS", result.stderr)

    def test_unknown_target_is_refused(self) -> None:
        manifest = fixture_manifest(self.directory, self.asset)
        result = run("fetch", "--target", "windows-aarch64", *common_args(self.directory, manifest, None))
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("unknown target", result.stderr)
        self.assertFalse((self.directory / "out").exists())


class BundleTests(unittest.TestCase):
    def setUp(self) -> None:
        self.temporary = tempfile.TemporaryDirectory()
        self.directory = Path(self.temporary.name)
        self.asset = b"\x7fELF not really a vips build, but pinned byte-for-byte"
        self.notices = self.directory / "notices.md"
        self.notices.write_text(
            "libvips 8.18.7, LGPL-3.0-or-later\nGNU LESSER GENERAL PUBLIC LICENSE\nGNU GENERAL PUBLIC LICENSE\n",
            encoding="utf-8",
        )
        self.bundle_dir = self.directory / "bundle"

    def tearDown(self) -> None:
        self.temporary.cleanup()

    def bundle(self, manifest: Path, server: AssetServer | None = None) -> subprocess.CompletedProcess[str]:
        return run(
            "bundle", "--target", "test-x86_64",
            "--bundle-dir", str(self.bundle_dir),
            "--notices", str(self.notices),
            *common_args(self.directory, manifest, server),
        )

    def test_bundle_installs_helper_and_checked_notices(self) -> None:
        manifest = fixture_manifest(self.directory, self.asset)
        with AssetServer({"vips-test": self.asset}) as server:
            result = self.bundle(manifest, server)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("ok bundle test-x86_64 helpers/vips", result.stdout)
        self.assertIn("budget", result.stdout)
        self.assertEqual((self.bundle_dir / "helpers" / "vips").read_bytes(), self.asset)
        self.assertEqual(
            (self.bundle_dir / "THIRD-PARTY-NOTICES.md").read_bytes(),
            self.notices.read_bytes(),
        )

    def test_bundle_refuses_notices_without_the_licence(self) -> None:
        self.notices.write_text("no licence recorded here\n", encoding="utf-8")
        manifest = fixture_manifest(self.directory, self.asset)
        with AssetServer({"vips-test": self.asset}) as server:
            result = self.bundle(manifest, server)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("LGPL", result.stderr)
        self.assertFalse((self.bundle_dir / "helpers" / "vips").exists())

    def test_bundle_refuses_a_total_over_the_size_budget(self) -> None:
        manifest = fixture_manifest(self.directory, self.asset, size_budget_bytes=len(self.asset) + 10)
        with AssetServer({"vips-test": self.asset}) as server:
            result = self.bundle(manifest, server)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("size budget", result.stderr)
        self.assertFalse((self.bundle_dir / "helpers" / "vips").exists())

    def test_bundle_refuses_notices_for_the_wrong_version(self) -> None:
        self.notices.write_text(
            "libvips 8.18.6, LGPL-3.0-or-later\nGNU GENERAL PUBLIC LICENSE\n", encoding="utf-8"
        )
        manifest = fixture_manifest(self.directory, self.asset)
        with AssetServer({"vips-test": self.asset}) as server:
            result = self.bundle(manifest, server)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("8.18.7", result.stderr)
        self.assertFalse((self.bundle_dir / "helpers" / "vips").exists())

    def test_bundle_requires_exactly_one_target(self) -> None:
        result = run(
            "bundle",
            "--bundle-dir", str(self.bundle_dir),
            "--manifest", str(MANIFEST),
            "--cache", str(self.directory / "cache"),
            "--out", str(self.directory / "out"),
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("exactly one", result.stderr)

    def test_bundle_requires_a_bundle_dir(self) -> None:
        manifest = fixture_manifest(self.directory, self.asset)
        result = run("bundle", "--target", "test-x86_64", *common_args(self.directory, manifest, None))
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("--bundle-dir", result.stderr)


if __name__ == "__main__":
    unittest.main()
