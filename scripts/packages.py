#!/usr/bin/env python3
"""Run a Cargo command on first-party workspace members only."""
import json
from pathlib import Path
import subprocess
import sys

metadata = json.loads(subprocess.check_output(
    ["cargo", "metadata", "--no-deps", "--format-version", "1"], text=True))
root = Path(metadata["workspace_root"])
packages = [p["name"] for p in metadata["packages"]
            if p["id"] in metadata["workspace_members"]
            and Path(p["manifest_path"]).relative_to(root).parts[0] != "vendor"]
args = ["cargo", sys.argv[1], "--locked"]
for name in sorted(packages):
    args += ["-p", name]
raise SystemExit(subprocess.call(args + sys.argv[2:]))
