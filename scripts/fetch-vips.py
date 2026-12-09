#!/usr/bin/env python3
"""Fetch or verify the pinned libvips 8.18.7 helper.

`packaging/vips/manifest.json` is the only source of targets, URLs, sizes and
SHA-256 digests. Like `desktop/scripts/vips.js` at official rev
82415edd33928745d9b0ac1b2eccbe6755d7ee7d, a cache is re-hashed before use, a
download is capped at its pinned size, verified and published atomically with
mode 0744. `verify` installs nothing; `fetch` copies each helper to
`<out>/<target>/helpers/<install_name>`; `bundle` copies one target's helper
to `<bundle-dir>/helpers/<install_name>` plus the checked notices file next
to it, refusing a bundle over the manifest size budget; defaults live under
`target/`.
"""
from __future__ import annotations

import argparse
import hashlib
import http.client
import json
import os
import re
import shutil
import signal
import sys
import tempfile
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_MANIFEST = ROOT / "packaging" / "vips" / "manifest.json"
DEFAULT_CACHE = ROOT / "target" / "vips-cache"
DEFAULT_OUT = ROOT / "target" / "vips"
DEFAULT_NOTICES = ROOT / "packaging" / "vips" / "THIRD-PARTY-NOTICES.md"
NOTICES_NAME = "THIRD-PARTY-NOTICES.md"
CHUNK = 1024 * 1024
SHA256 = re.compile(r"^[0-9a-f]{64}$")
TARGET = re.compile(r"^[a-z0-9]+-[a-z0-9_]+$")
FILE_NAME = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._-]*$")

class FetchError(Exception):
    """A manifest, download, verification or install failure. Always fatal."""


class HttpsRedirects(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args):
        if not args[5].startswith("https://"):
            fail(f"redirect target is not HTTPS: {args[5]}")
        return super().redirect_request(*args)
OPENER = urllib.request.build_opener(HttpsRedirects())

def fail(message: str) -> None:
    raise FetchError(message)

def _terminate(signum: int, _frame: object) -> None:
    raise SystemExit(128 + signum)

def load_manifest(path: Path) -> dict:
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except OSError as error:
        fail(f"cannot read manifest {path}: {error}")
    except json.JSONDecodeError as error:
        fail(f"manifest {path} is not valid JSON: {error}")
    validate_manifest(data, path)
    return data

def validate_manifest(data: object, path: Path) -> None:
    if not isinstance(data, dict) or data.get("schema") != 1:
        fail(f"manifest {path}: expected an object with schema 1")
    for key in ("package", "version", "release", "license", "source", "notices", "upstream_reference"):
        if not isinstance(data.get(key), str) or not data[key]:
            fail(f"manifest {path}: `{key}` must be a non-empty string")
    for key in ("source", "notices"):
        if not data[key].startswith("https://"):
            fail(f"manifest {path}: `{key}` must be an HTTPS URL")
    budget = data.get("size_budget_bytes")
    if not isinstance(budget, int) or isinstance(budget, bool) or budget <= 0:
        fail(f"manifest {path}: `size_budget_bytes` must be a positive integer")
    assets = data.get("assets")
    if not isinstance(assets, list) or not assets:
        fail(f"manifest {path}: `assets` must be a non-empty list")
    targets: set[str] = set()
    names: set[str] = set()
    for index, asset in enumerate(assets):
        where = f"manifest {path}: assets[{index}]"
        if not isinstance(asset, dict):
            fail(f"{where} must be an object")
        for key in ("target", "os", "arch", "name", "install_name", "sha256"):
            if not isinstance(asset.get(key), str) or not asset[key]:
                fail(f"{where}: `{key}` must be a non-empty string")
        if not TARGET.fullmatch(asset["target"]):
            fail(f"{where}: target `{asset['target']}` is not a lowercase slug")
        for key in ("name", "install_name"):
            if not FILE_NAME.fullmatch(asset[key]):
                fail(f"{where}: `{key}` `{asset[key]}` is not a single file name")
        if not SHA256.fullmatch(asset["sha256"]):
            fail(f"{where}: sha256 must be 64 lowercase hex characters")
        for key in ("size", "installed_size"):
            value = asset.get(key)
            if not isinstance(value, int) or isinstance(value, bool) or value <= 0:
                fail(f"{where}: `{key}` must be a positive integer")
        if asset["installed_size"] != asset["size"]:
            fail(f"{where}: installed_size must equal size (the helper is a single executable)")
        if asset["size"] > budget:
            fail(f"{where}: size {asset['size']} exceeds the {budget}-byte size budget")
        if asset["target"] in targets or asset["name"] in names:
            fail(f"{where}: duplicate target or asset name")
        targets.add(asset["target"])
        names.add(asset["name"])

def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as file:
        for chunk in iter(lambda: file.read(CHUNK), b""):
            digest.update(chunk)
    return digest.hexdigest()

def file_matches(path: Path, asset: dict) -> bool:
    try:
        if path.is_symlink() or not path.is_file():
            return False
        if path.stat().st_size != asset["size"]:
            return False
        return sha256_file(path) == asset["sha256"]
    except OSError:
        return False

def download(asset: dict, base_url: str, cache: Path) -> Path:
    url = f"{base_url.rstrip('/')}/{urllib.parse.quote(asset['name'])}"
    if not url.startswith("https://") and not base_url.startswith(("http://127.0.0.1:", "http://localhost:")):
        fail(f"{asset['name']}: refusing non-HTTPS URL {url}")
    cache.mkdir(parents=True, exist_ok=True)
    descriptor, temporary_name = tempfile.mkstemp(prefix=f".{asset['name']}-", dir=cache)
    temporary = Path(temporary_name)
    try:
        with os.fdopen(descriptor, "wb") as output:
            try:
                with OPENER.open(url, timeout=60) as response:
                    declared = response.headers.get("Content-Length")
                    if declared is not None:
                        try:
                            declared_size = int(declared)
                        except ValueError:
                            fail(f"{asset['name']}: invalid Content-Length {declared!r}")
                        if declared_size != asset["size"]:
                            fail(f"{asset['name']}: server size {declared_size} != pinned size {asset['size']}")
                    digest = hashlib.sha256()
                    total = 0
                    for chunk in iter(lambda: response.read(CHUNK), b""):
                        total += len(chunk)
                        if total > asset["size"]:
                            fail(f"{asset['name']}: download exceeds pinned size {asset['size']}")
                        digest.update(chunk)
                        output.write(chunk)
            except (urllib.error.URLError, http.client.HTTPException, TimeoutError, OSError) as error:
                fail(f"{asset['name']}: download failed: {error}")
        if total != asset["size"]:
            fail(f"{asset['name']}: downloaded {total} bytes, expected {asset['size']}")
        actual = digest.hexdigest()
        if actual != asset["sha256"]:
            fail(f"{asset['name']}: SHA-256 {actual} does not match pinned {asset['sha256']}")
        if temporary.stat().st_size != asset["size"] or sha256_file(temporary) != asset["sha256"]:
            fail(f"{asset['name']}: staged file changed before install")
        os.chmod(temporary, 0o744)
        installed = cache / asset["name"]
        os.replace(temporary, installed)
        return installed
    finally:
        if temporary.exists():
            temporary.unlink()

def ensure_asset(asset: dict, base_url: str, cache: Path) -> Path:
    cached = cache / asset["name"]
    return cached if file_matches(cached, asset) else download(asset, base_url, cache)

def _publish(source: Path, destination: Path, asset: dict | None, mode: int = 0o744) -> Path:
    destination.parent.mkdir(parents=True, exist_ok=True)
    descriptor, temporary_name = tempfile.mkstemp(prefix=f".{destination.name}-", dir=destination.parent)
    os.close(descriptor)
    temporary = Path(temporary_name)
    try:
        shutil.copyfile(source, temporary)
        os.chmod(temporary, mode)
        if asset is not None and (
            temporary.stat().st_size != asset["size"] or sha256_file(temporary) != asset["sha256"]
        ):
            fail(f"{asset['target']}: installed copy does not match its pinned digest")
        os.replace(temporary, destination)
        return destination
    finally:
        if temporary.exists():
            temporary.unlink()

def install(cached: Path, asset: dict, out: Path) -> Path:
    return _publish(cached, out / asset["target"] / "helpers" / asset["install_name"], asset)

def bundle(cached: Path, asset: dict, bundle_dir: Path, notices: Path, version: str, budget: int) -> int:
    try:
        notices_bytes = notices.read_bytes()
        notices_text = notices_bytes.decode("utf-8")
    except (OSError, UnicodeDecodeError) as error:
        fail(f"{asset['target']}: cannot read notices {notices}: {error}")
    if version not in notices_text or "LGPL" not in notices_text or "GNU GENERAL PUBLIC LICENSE" not in notices_text:
        fail(f"{asset['target']}: notices {notices} must name libvips {version} and include the GPL and LGPL licence texts")
    total = asset["size"] + len(notices_bytes)
    if total > budget:
        fail(f"{asset['target']}: bundle of {total} bytes exceeds the {budget}-byte size budget")
    _publish(notices, bundle_dir / NOTICES_NAME, None, mode=0o644)
    _publish(cached, bundle_dir / "helpers" / asset["install_name"], asset)
    return total

def selected_assets(manifest: dict, targets: list[str] | None) -> list[dict]:
    assets = manifest["assets"]
    if not targets:
        return assets
    known = {asset["target"] for asset in assets}
    unknown = sorted(set(targets) - known)
    if unknown:
        fail(f"unknown target(s) {', '.join(unknown)}; manifest pins {', '.join(sorted(known))}")
    wanted = set(targets)
    return [asset for asset in assets if asset["target"] in wanted]

def parse_args(argv: list[str] | None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("command", choices=("fetch", "verify", "bundle"))
    parser.add_argument("--target", action="append", metavar="TARGET", help="manifest target; repeatable")
    parser.add_argument("--manifest", type=Path, default=DEFAULT_MANIFEST)
    parser.add_argument("--cache", type=Path, default=DEFAULT_CACHE)
    parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
    parser.add_argument("--base-url", help="override the manifest download base (fixture tests only)")
    parser.add_argument("--bundle-dir", type=Path, help="directory holding the executable; bundle installs helpers/ beside it")
    parser.add_argument("--notices", type=Path, default=DEFAULT_NOTICES, help="licence notices file copied by bundle")
    return parser.parse_args(argv)

def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    try:
        signal.signal(signal.SIGTERM, _terminate)
    except (ValueError, OSError):
        pass
    try:
        manifest = load_manifest(args.manifest)
        base_url = args.base_url or manifest["source"]
        if args.command == "bundle":
            if args.bundle_dir is None:
                fail("bundle requires --bundle-dir")
            selected = selected_assets(manifest, args.target)
            if len(selected) != 1:
                fail(f"bundle requires exactly one --target, got {len(selected)}")
            asset = selected[0]
            cached = ensure_asset(asset, base_url, args.cache)
            total = bundle(cached, asset, args.bundle_dir, args.notices, manifest["version"], manifest["size_budget_bytes"])
            print(f"ok bundle {asset['target']} helpers/{asset['install_name']} {asset['size']} {asset['sha256']} total {total} budget {manifest['size_budget_bytes']}")
            return 0
        for asset in selected_assets(manifest, args.target):
            cached = ensure_asset(asset, base_url, args.cache)
            if args.command == "fetch":
                install(cached, asset, args.out)
            print(f"ok {asset['target']} {asset['name']} {asset['size']} {asset['sha256']}")
    except (FetchError, OSError) as error:
        print(f"error: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
