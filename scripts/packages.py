#!/usr/bin/env python3
"""Run a Cargo command on first-party workspace members only.

Usage: packages.py <cargo-command> [--exclude <package>]... [cargo args...]
`--exclude` tokens are consumed here (repeated allowed) and remove that
first-party package from the -p selection instead of reaching Cargo (which
rejects --exclude together with -p).
"""
import json
from pathlib import Path
import subprocess
import sys

exclude = set()
passthrough = []
argv = sys.argv[2:]
i = 0
while i < len(argv):
    arg = argv[i]
    if arg == "--exclude" and i + 1 < len(argv):
        exclude.add(argv[i + 1])
        i += 2
    elif arg.startswith("--exclude="):
        exclude.add(arg.split("=", 1)[1])
        i += 1
    else:
        passthrough.append(arg)
        i += 1

metadata = json.loads(subprocess.check_output(
    ["cargo", "metadata", "--no-deps", "--format-version", "1"], text=True))
root = Path(metadata["workspace_root"])
packages = [p["name"] for p in metadata["packages"]
            if p["id"] in metadata["workspace_members"]
            and Path(p["manifest_path"]).relative_to(root).parts[0] != "vendor"
            and p["name"] not in exclude]
args = ["cargo", sys.argv[1], "--locked"]
for name in sorted(packages):
    args += ["-p", name]
raise SystemExit(subprocess.call(args + passthrough))
