#!/bin/sh
# Cargo 1.100 build-dir layout: <profile>/build/<crate>/<hash>/ (also cross targets).
# Dry-run by default. TARGET_DIR overrides cargo metadata's build_directory.
# PRUNE_MAXSIZE: bytes or decimal KB/MB/GB (default 8GB). DRY_RUN=0 deletes.
# Oldest hash-directory mtime first; artifacts outside build hashes are retained.
# Run only while builds are stopped. Holds existing profiles' Cargo locks;
# exit 3 means contention. Never cargo clean, never follow directory symlinks.
set -eu
cd "$(dirname "$0")/.."
python3 -I - <<'PY'
import errno
import fcntl
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys


def run():
    raw = os.environ.get("PRUNE_MAXSIZE", "8GB")
    match = re.fullmatch(r"([0-9]+(?:\.[0-9]+)?)\s*(B|KB|MB|GB)?", raw.upper())
    if not match:
        raise ValueError("PRUNE_MAXSIZE must be bytes or e.g. 8GB")
    cap = int(float(match[1]) * {None: 1, "B": 1, "KB": 1000, "MB": 10**6, "GB": 10**9}[match[2]])
    dry = os.environ.get("DRY_RUN", "1")
    if dry not in ("0", "1"):
        raise ValueError("DRY_RUN must be 0 or 1")
    target = os.environ.get("TARGET_DIR")
    if not target:
        meta = json.loads(subprocess.check_output(["cargo", "metadata", "--format-version", "1", "--no-deps"]))
        target = meta.get("build_directory", meta["target_directory"])
    target = Path(target).resolve(strict=True)
    if not target.is_dir() or target == Path(target.anchor):
        raise ValueError("TARGET_DIR must be a non-root directory")

    # Native profiles and <target-triple>/<profile>, without following symlinks.
    profiles = []
    for entry in target.iterdir():
        if entry.is_symlink() or not entry.is_dir():
            continue
        if (entry / "build").exists():
            profiles.append(entry)
        else:
            profiles.extend(p for p in entry.iterdir() if not p.is_symlink() and p.is_dir() and (p / "build").exists())
    locks = []
    for profile in profiles:
        for name in (".cargo-lock", ".cargo-build-lock"):
            path = profile / name
            # O_NOFOLLOW also prevents an externally linked lock being opened.
            fd = os.open(path, os.O_CREAT | os.O_RDWR | os.O_NOFOLLOW, 0o600)
            locks.append(fd)
            try:
                fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except OSError as error:
                if error.errno not in (errno.EAGAIN, errno.EWOULDBLOCK):
                    raise
                print("prune-target: cargo holds a build lock; skipped", file=sys.stderr)
                return 3

    def size(path):
        total = 0
        def failed(error):
            raise error
        for root, _, files in os.walk(path, followlinks=False, onerror=failed):
            total += sum((Path(root) / name).lstat().st_size for name in files)
        return total

    candidates = []
    for profile in profiles:
        build = profile / "build"
        if build.is_symlink():
            continue
        for crate in build.iterdir():
            if crate.is_symlink() or not crate.is_dir():
                continue
            for path in crate.iterdir():
                if not path.is_symlink() and path.is_dir() and re.fullmatch(r"[0-9a-fA-F]+", path.name):
                    candidates.append((path.stat().st_mtime, path))
    total = size(target)
    print(f"prune-target: {total} bytes (cap {cap}); {'dry run' if dry == '1' else 'deleting'}")
    for _, path in sorted(candidates):
        if total <= cap:
            break
        amount = size(path)
        print(f"{'would delete' if dry == '1' else 'deleting'} {path}")
        if dry == "0":
            shutil.rmtree(path)
        total -= amount
    print(f"prune-target: {'projected' if dry == '1' else 'remaining'} {total} bytes")
    if total > cap:
        print("prune-target: WARNING: retained files exceed cap; no more recognized build hashes", file=sys.stderr)
    return 0


try:
    sys.exit(run())
except (OSError, ValueError, subprocess.CalledProcessError) as error:
    print(f"prune-target: {error}", file=sys.stderr)
    sys.exit(1)
PY
