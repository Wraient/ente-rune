#!/usr/bin/env python3
"""Compile-free repo invariants (ARCHITECTURE.md "Guardrails"). Python 3.11+, stdlib only.

Run through scripts/guardrails.sh. Prints every problem and exits 1 if there is any.
Vendored upstream code (vendor/) is exempt from everything except the layering rules.
"""
import json
import os
import re
import subprocess
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
MAX_LINES = 800
EXCEPTIONS = "scripts/file-size-exceptions.json"
HEADLESS = {"ente-sync", "ente-store", "ente-media"}
UI = re.compile(r"^(rune(-.*)?|ente-ui)$")
SUPPRESSION = re.compile(r"#!?\[\s*(allow|expect)\s*\(")
# Split so this file does not match itself.
MACHINE_PATH = re.compile("/" + r"(home|Users)/[A-Za-z0-9_.-]+(?=[/\\\s\"'`)\]]|$)")

problems = []


def fail(msg):
    problems.append(msg)


def git(*args):
    return subprocess.run(["git", *args], cwd=ROOT, capture_output=True, text=True)


def tier(rel):
    """apps, features, crates or vendor, from a package's directory relative to the root."""
    return Path(rel).parts[0]


def repo_files():
    out = git("ls-files", "--cached", "--others", "--exclude-standard", "-z").stdout
    return sorted({f for f in out.split("\0") if f and (ROOT / f).is_file()})


def check_packages():
    meta = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--no-deps", "--format-version", "1", "--locked"], cwd=ROOT, text=True))
    pkgs = {p["name"]: p for p in meta["packages"] if p["id"] in meta["workspace_members"]}
    rel = {n: Path(p["manifest_path"]).parent.relative_to(ROOT).as_posix() for n, p in pkgs.items()}
    local = {n: sorted({d["name"] for d in p["dependencies"] if d["name"] in pkgs}) for n, p in pkgs.items()}

    for name, path in rel.items():
        t, d = tier(path), Path(path).name
        want = {"apps": f"ente-{d}", "crates": d, "features": d}.get(t)
        if t not in ("apps", "crates", "features", "vendor"):
            fail(f"{path}: workspace members live under apps/, crates/, features/ or vendor/")
        elif want and name != want:
            fail(f"{path}: package must be named `{want}`, found `{name}`")
        elif t == "crates" and not name.startswith("ente-"):
            fail(f"{path}: crates are named `ente-<thing>`")
        elif t == "features" and not name.startswith("ente-feature-"):
            fail(f"{path}: features are named `ente-feature-<id>`")

        for dep in local[name]:
            dt = tier(rel[dep])
            if dt == "apps":
                fail(f"{name} -> {dep}: nothing depends on an app")
            elif t == "features" and dt == "features":
                fail(f"{name} -> {dep}: features never depend on other features")
            elif t in ("crates", "vendor") and dt == "features":
                fail(f"{name} -> {dep}: crates never depend on features")
            elif t == "vendor" and dt != "vendor":
                fail(f"{name} -> {dep}: vendored upstream code only depends on vendored code")

        if t == "vendor":
            continue
        manifest = tomllib.loads((ROOT / path / "Cargo.toml").read_text())
        if manifest.get("lints", {}).get("workspace") is not True:
            fail(f"{path}/Cargo.toml: first-party crates set `[lints] workspace = true`")
        for d in pkgs[name]["dependencies"]:
            if d.get("path") and d["name"] not in pkgs:
                fail(f"{name} -> {d['name']}: path dependencies must be workspace members (so layering sees them)")
        for target in pkgs[name]["targets"]:
            src = Path(target["src_path"])
            if "#![forbid(unsafe_code)]" not in src.read_text():
                fail(f"{src.relative_to(ROOT)}: crate root needs `#![forbid(unsafe_code)]`")

    # Headless crates stay headless through every local hop, not just direct dependencies.
    for root in sorted(HEADLESS & pkgs.keys()):
        seen, stack = set(), [(root, [root])]
        while stack:
            name, chain = stack.pop()
            for d in pkgs[name]["dependencies"]:
                if UI.match(d["name"]):
                    fail(f"{' -> '.join(chain + [d['name']])}: headless crates never reach Rune or ente-ui")
                elif d["name"] in pkgs and d["name"] not in seen:
                    seen.add(d["name"])
                    stack.append((d["name"], chain + [d["name"]]))


def check_files(files):
    ceilings = json.loads((ROOT / EXCEPTIONS).read_text())
    for path, ceiling in ceilings.items():
        if path not in files:
            fail(f"{EXCEPTIONS}: `{path}` no longer exists; remove its entry")

    base_ref = os.environ.get("GUARDRAILS_BASE", "origin/main")
    base = git("show", f"{base_ref}:{EXCEPTIONS}")
    if base.returncode == 0:
        before = json.loads(base.stdout)
        for path, ceiling in ceilings.items():
            if ceiling > before.get(path, MAX_LINES):
                fail(f"{EXCEPTIONS}: `{path}` ceiling rose above {base_ref}'s; split the file instead")

    for path in files:
        if path.startswith("vendor/"):
            continue
        text = (ROOT / path).read_text(errors="replace")
        if MACHINE_PATH.search(text):
            line = next(i for i, ln in enumerate(text.splitlines(), 1) if MACHINE_PATH.search(ln))
            fail(f"{path}:{line}: machine-specific home path; use a repo-relative path or `~`")
        if not path.endswith(".rs"):
            continue
        lines = text.splitlines()
        ceiling = ceilings.get(path)
        if ceiling is not None and len(lines) < ceiling:
            fail(f"{EXCEPTIONS}: `{path}` shrank to {len(lines)} lines; lower its ceiling (or drop it at <= {MAX_LINES})")
        if len(lines) > (ceiling or MAX_LINES):
            fail(f"{path}: {len(lines)} lines exceeds {ceiling or MAX_LINES}; split it by capability")
        for i, line in enumerate(lines):
            if SUPPRESSION.search(line) and "// reason:" not in line and "// reason:" not in (lines[i - 1] if i else ""):
                fail(f"{path}:{i + 1}: lint suppression needs a `// reason:` comment on or above it")


def main():
    check_packages()
    check_files(repo_files())
    for p in problems:
        print(f"guardrails: {p}")
    print(f"guardrails: {'FAILED' if problems else 'ok'} ({len(problems)} problem(s))")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
