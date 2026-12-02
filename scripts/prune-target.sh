#!/bin/sh
# Cargo 1.100 build-dir layout: <profile>/build/<crate>/<hash>/ (also cross targets).
# Dry-run by default. TARGET_DIR overrides cargo metadata's build_directory.
# PRUNE_MAXSIZE: bytes or decimal KB/MB/GB (default 8GB). DRY_RUN=0 deletes.
# Oldest hash-directory mtime first; artifacts outside build hashes are retained.
# Run only while builds are stopped. Holds existing profiles' Cargo locks;
# exit 3 means contention. Never cargo clean, never follow directory symlinks.
set -eu
caller_dir="$(pwd -P)"
cd "$(dirname "$0")/.."
python3 -I - "$caller_dir" <<'PY'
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
    if target == "":
        raise ValueError("TARGET_DIR is set but empty")
    if target is None:
        meta = json.loads(subprocess.check_output(["cargo", "metadata", "--format-version", "1", "--no-deps"]))
        target = meta.get("build_directory", meta["target_directory"])
    target = (Path(sys.argv[1]) / target).resolve(strict=True)
    if not target.is_dir() or target == Path(target.anchor):
        raise ValueError("TARGET_DIR must be a non-root directory")
    tag = target / "CACHEDIR.TAG"
    if tag.is_symlink() or not tag.is_file():
        raise ValueError("TARGET_DIR lacks Cargo CACHEDIR.TAG")
    with tag.open("rb") as stream:
        if stream.read(43) != b"Signature: 8a477f597d28d172789f06886806bc55":
            raise ValueError("TARGET_DIR has an invalid CACHEDIR.TAG")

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
    locked_profiles = []
    for profile in profiles:
        profile_locks = []
        for name in (".cargo-lock", ".cargo-build-lock"):
            path = profile / name
            # O_NOFOLLOW also prevents an externally linked lock being opened.
            try:
                fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW)
            except FileNotFoundError:
                continue
            locks.append(fd)
            profile_locks.append(fd)
            try:
                fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except OSError as error:
                if error.errno not in (errno.EAGAIN, errno.EWOULDBLOCK):
                    raise
                print("prune-target: cargo holds a build lock; skipped", file=sys.stderr)
                return 3
        if profile_locks:
            locked_profiles.append(profile)

    def failed(error):
        raise error

    def entries(path):
        yield path.lstat()
        for root, dirs, files in os.walk(path, followlinks=False, onerror=failed):
            for name in dirs + files:
                yield (Path(root) / name).lstat()

    # Count allocated storage once per inode. References inside surviving paths
    # keep a hardlinked artifact charged when a build hash is removed.
    inodes = {}
    for stat in entries(target):
        key = stat.st_dev, stat.st_ino
        if key not in inodes:
            inodes[key] = [stat.st_blocks * 512, 0]
        inodes[key][1] += 1

    candidates = []
    for profile in locked_profiles:
        build = profile / "build"
        if build.is_symlink():
            continue
        for crate in build.iterdir():
            if crate.is_symlink() or not crate.is_dir():
                continue
            for path in crate.iterdir():
                if not path.is_symlink() and path.is_dir() and re.fullmatch(r"[0-9a-fA-F]+", path.name):
                    candidates.append((path.stat().st_mtime, path))
    total = sum(size for size, _ in inodes.values())
    print(f"prune-target: {total} bytes (cap {cap}); {'dry run' if dry == '1' else 'deleting'}")
    for _, path in sorted(candidates):
        if total <= cap:
            break
        removed = list(entries(path))
        print(f"{'would delete' if dry == '1' else 'deleting'} {path}")
        if dry == "0":
            shutil.rmtree(path)
        for stat in removed:
            key = stat.st_dev, stat.st_ino
            inodes[key][1] -= 1
            if inodes[key][1] == 0:
                total -= inodes[key][0]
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
