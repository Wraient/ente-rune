#!/bin/sh
# Review committed first-party source/docs only; never include untracked files,
# credential/config files or ambient instructions. Run after committing.
# Usage: scripts/xreview.sh 'task description'
# BASE=origin/main; XREVIEW_TIMEOUT=900 seconds. Requires OpenCode 2.4+.
set -eu
cd "$(dirname "$0")/.."
python3 -I - "$@" <<'PY'
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile


def git(*args):
    return subprocess.check_output(["git", *args])


def allowed(path):
    # Deliberately small allowlist. Extend explicitly when adding a new source
    # kind; no .env, key material, local config, vendor payloads or binary files.
    p = Path(path)
    return (path == "AGENTS.md" or
            (p.suffix == ".md" and path.startswith("docs/")) or
            (p.suffix in (".py", ".sh") and path.startswith("scripts/")) or
            (p.suffix == ".rs" and path.startswith(("apps/", "crates/", "features/"))))


def run():
    if os.environ.get("CI") or os.environ.get("GITHUB_ACTIONS") == "true":
        raise RuntimeError("local review only; refusing CI")
    if len(sys.argv) != 2 or not sys.argv[1].strip():
        raise RuntimeError("usage: scripts/xreview.sh 'task description' (no credentials)")
    base = os.environ.get("BASE", "origin/main")
    revision = git("merge-base", base, "HEAD").decode().strip()
    paths = [os.fsdecode(p) for p in git("diff", "--name-only", "--no-renames", "-z", revision, "HEAD").split(b"\0") if p]
    if not paths:
        raise RuntimeError("empty diff")
    if any(not allowed(p) for p in paths):
        raise RuntimeError("diff includes files outside the source/docs allowlist; review those manually")
    prompt = ["Review this PR using only the attached context. No tools. Return file:line findings with concrete failure scenarios. End with XREVIEW-DONE: <n> findings.",
              "Task: " + sys.argv[1]]
    for doc in ("AGENTS.md", "docs/garden/review-checklist.md", "docs/garden/decisions.md"):
        prompt += ["--- " + doc, git("show", "HEAD:" + doc).decode()]
    prompt += ["--- committed diff", git("diff", "--no-ext-diff", "--no-textconv", "--no-renames", revision, "HEAD", "--", *paths).decode()]
    content = "\n".join(prompt)
    # A tripwire, not a general secret detector. Only review trusted source:
    # no scanner can prove arbitrary source text contains no credentials.
    if re.search(r"BEGIN [A-Z ]*PRIVATE KEY|gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|AKIA[A-Z0-9]{16}", content):
        raise RuntimeError("prompt matches a credential marker; review manually")
    binary = shutil.which("opencode")
    if not binary:
        raise RuntimeError("opencode not installed")
    with tempfile.TemporaryDirectory(prefix="xreview-") as directory:
        root = Path(directory).resolve()
        checkout = Path(git("rev-parse", "--show-toplevel").decode().strip()).resolve()
        if root.is_relative_to(checkout):
            raise RuntimeError("temporary review directory is inside the checkout; set TMPDIR outside it")
        (root / "prompt.md").write_text(content)
        (root / "opencode.json").write_text(json.dumps({"permission": {"*": "deny"}}))
        # A private server plus empty HOME/config prevent global/project rules,
        # plugins and MCP config entering context. Auth stays in its usual data
        # directory; it is consumed by OpenCode, never attached to the prompt.
        env = {"PATH": os.environ["PATH"], "HOME": directory,
               "XDG_CONFIG_HOME": directory,
               "XDG_DATA_HOME": os.environ.get("XDG_DATA_HOME", str(Path.home() / ".local/share")),
               "XDG_CACHE_HOME": os.environ.get("XDG_CACHE_HOME", str(Path.home() / ".cache")),
               "OPENCODE_DISABLE_CLAUDE_CODE": "1",
               "OPENCODE_DISABLE_PROJECT_CONFIG": "1",
               "OPENCODE_CONFIG": str(root / "opencode.json")}
        result = subprocess.run([binary, "run", "--standalone", "-m", "opencode/deepseek-v4.1-flash-free", "--archived",
                                 "-f", str(root / "prompt.md"), "Review the attached PR context. No tools. End with XREVIEW-DONE: <n> findings."],
                                cwd=root, env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True,
                                timeout=float(os.environ.get("XREVIEW_TIMEOUT", "900")))
        if result.returncode:
            raise RuntimeError(f"OpenCode exited {result.returncode}; review incomplete (diagnostics withheld)")
        lines = result.stdout.rstrip().splitlines()
        if not lines or not re.fullmatch(r"XREVIEW-DONE: [0-9]+ findings?", lines[-1].strip()):
            raise RuntimeError("missing completion marker; review incomplete")
        print(result.stdout, end="")
    return 0


try:
    sys.exit(run())
except RuntimeError as error:
    print(f"xreview: {error}", file=sys.stderr)
    sys.exit(1)
except (OSError, ValueError, subprocess.SubprocessError) as error:
    # Do not echo model diagnostics or command arguments (which include task).
    print(f"xreview: {type(error).__name__}: review failed or incomplete", file=sys.stderr)
    sys.exit(1)
PY
