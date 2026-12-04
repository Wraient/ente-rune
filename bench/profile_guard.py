#!/usr/bin/env python3
"""Check cooperating apps' profile separation after their scope is stopped.

Not filesystem confinement. Missing real base directories are acceptable;
any other inspection error rejects the row. Symlinks are inspected, not followed.
"""
import os
import stat
from pathlib import Path
import sys


def entries(root):
    """Yield every entry, including directories, without hiding walk errors."""
    # Python 3.14 is_dir() suppresses OSError; use strict metadata reads.
    # https://docs.python.org/3.14/library/pathlib.html#querying-file-type-and-status
    mode = root.lstat().st_mode
    yield root
    if stat.S_ISDIR(mode):
        with os.scandir(root) as children:
            for child in children:
                yield from entries(Path(child.path))


def check(marker, isolated, real):
    boundary = Path(marker).stat().st_mtime_ns
    if not any(p.lstat().st_mtime_ns > boundary
               for root in isolated for p in entries(Path(root))):
        raise ValueError("app wrote nothing inside the run directories")
    # Discover matching roots, then inspect ALL descendants, regardless of name.
    # Exhaust every walk: a later unreadable directory must still fail the check.
    changed = False
    for base in real:
        base = Path(base)
        try:
            base.lstat()
        except FileNotFoundError:
            continue
        for path in entries(base):
            if any('ente' in part.lower() for part in path.relative_to(base).parts):
                st = path.lstat()
                if max(st.st_mtime_ns, st.st_ctime_ns) > boundary:
                    changed = True
    if changed:
        raise ValueError("real Ente profile changed during the run")


def main():
    try:
        split = sys.argv.index('--')
        check(sys.argv[1], sys.argv[2:split], sys.argv[split + 1:])
    except (OSError, ValueError) as error:
        print(f"profile guard: incomplete or failed inspection: {error}", file=sys.stderr)
        return 1
    print("profile guard: run-directory writes found; real Ente profiles untouched through shutdown")
    return 0


if __name__ == '__main__':
    sys.exit(main())
