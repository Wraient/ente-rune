#!/usr/bin/env python3
"""Check cooperating apps' profile separation after their scope is stopped.

Not filesystem confinement. Missing real base directories are acceptable;
any other inspection error rejects the row. Symlink bases or matching profile
roots reject inspection; descendant symlinks are inspected, not followed.

Only direct children of each real XDG base can be profile roots, and only the
exact app data-directory names below count. Anything else under the bases is
not walked or compared.
"""
import json
import os
import stat
from pathlib import Path
import sys

# Ente user-data directory names, matched case-insensitively:
#   - Electron: desktop/package.json:2,58 ("name"/"productName" "ente") puts
#     userData in $XDG_CONFIG_HOME/ente.
#   - ente-rune: the keyring service is io.ente.rune
#     (crates/ente-sync/src/session.rs:88). apps/desktop does not wire its XDG
#     data directories yet, so io.ente.rune, ente-desktop and ente-rune are
#     allowlisted ahead of that wiring.
PROFILE_ROOTS = frozenset({"ente", "io.ente.rune", "ente-desktop", "ente-rune"})


def entries(root):
    """Yield every entry, including directories, without hiding walk errors.

    Symlinks are yielded, never followed.
    """
    # Python 3.14 is_dir() suppresses OSError; use strict metadata reads.
    # https://docs.python.org/3.14/library/pathlib.html#querying-file-type-and-status
    mode = root.lstat().st_mode
    yield root
    if stat.S_ISDIR(mode):
        with os.scandir(root) as children:
            for child in children:
                yield from entries(Path(child.path))


def profile_roots(real):
    """Yield the allowlisted direct profile-root children of each real base.

    A missing base is acceptable; a symlinked or non-directory base and a
    symlinked profile root reject inspection. Nothing outside the roots is
    read, so unrelated paths whose names merely contain an app name cannot
    reject the row or count as profile changes.
    """
    for base in real:
        base = Path(base)
        try:
            mode = base.lstat().st_mode
        except FileNotFoundError:
            continue
        if stat.S_ISLNK(mode):
            raise ValueError("real XDG base is a symlink; inspection cannot prove separation")
        if not stat.S_ISDIR(mode):
            raise ValueError("real XDG base is not a directory")
        with os.scandir(base) as children:
            for child in children:
                if child.name.lower() not in PROFILE_ROOTS:
                    continue
                path = Path(child.path)
                if stat.S_ISLNK(path.lstat().st_mode):
                    raise ValueError("real Ente profile root is a symlink; inspection cannot prove separation")
                yield path


def check_workdir(work, real):
    work = Path(work).resolve()
    for base in real:
        base = Path(base).resolve()
        if work == base or work in base.parents or base in work.parents:
            raise ValueError("benchmark workdir overlaps a real XDG profile tree; choose another TMPDIR")


def snapshot(real):
    # Keep only the profile roots, not every descendant. The final walk checks
    # modifications; these identities also detect whole-root removal/rename.
    return [str(path) for path in profile_roots(real)]


def check(marker, isolated, real, before=()):
    boundary = Path(marker).stat().st_mtime_ns
    for path in before:
        try:
            Path(path).lstat()
        except FileNotFoundError:
            raise ValueError("real Ente profile root removed or renamed") from None
    if not any(p.lstat().st_mtime_ns > boundary
               for root in isolated for p in entries(Path(root))):
        raise ValueError("app wrote nothing inside the run directories")
    # Exhaust every walk: a later unreadable directory must still fail the check.
    changed = False
    for root in profile_roots(real):
        for path in entries(root):
            st = path.lstat()
            if max(st.st_mtime_ns, st.st_ctime_ns) > boundary:
                changed = True
    if changed:
        raise ValueError("real Ente profile changed during the run")


def main():
    try:
        args = sys.argv[1:]
        if args[0] == '--workdir':
            check_workdir(args[1], args[2:])
            return 0
        if args[0] == '--snapshot':
            Path(args[1]).write_text(json.dumps(snapshot(args[2:])))
            return 0
        if args[0] != '--baseline':
            raise ValueError("pre-launch profile baseline required")
        before = json.loads(Path(args[1]).read_text())
        args = args[2:]
        split = args.index('--')
        check(args[0], args[1:split], args[split + 1:], before)
    except (OSError, ValueError) as error:
        reason = str(error) if isinstance(error, ValueError) else "filesystem inspection failed"
        print(f"profile guard: incomplete or failed inspection: {reason}", file=sys.stderr)
        return 1
    print("profile guard: run-directory writes found; real Ente profiles untouched through shutdown")
    return 0


if __name__ == '__main__':
    sys.exit(main())
