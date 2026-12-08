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
HEADLESS = {"ente-sync", "ente-store", "ente-media", "ente-upload", "ente-video"}
UI = re.compile(r"^(rune(-.*)?|ente-ui)$")
SUPPRESSION = re.compile(r"#!?\[\s*(allow|expect)\s*\(")
# Split so this file does not match itself.
MACHINE_PATH = re.compile("/" + r"(home|Users)/[A-Za-z0-9_.-]+(?=[/\\\s\"'`)\]]|$)")

problems = []


def fail(msg):
    problems.append(msg)


def git(*args, raw=False):
    return subprocess.run(["git", *args], cwd=ROOT, capture_output=True, text=not raw)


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


# PR size budget: PRs stay reviewable when they split by capability. Local runs
# (scripts/guardrails.sh) warn only, so pre-push is never blocked; CI sets
# PR_SIZE_STRICT=1 on pull requests, where over budget fails (as does an
# unresolvable base or failed diff: the strict gate never passes unmeasured).
# The single escape hatch is the `size-exception` PR label, which the workflow
# maps to PR_SIZE_EXCEPTION=1; the diff must also touch
# docs/garden/decisions.md with the reason it cannot split (except the
# grandfathered PRs below). BASE selects the comparison base (default origin/main); PR_SIZE_BUDGET the line budget
# (default 1000). Counts changed lines (added+deleted) vs the merge base,
# excluding tests, fixtures, docs, vendor, benches and Cargo.lock. `--no-renames`
# counts a pure move as a delete plus an add.
PR_SIZE_BUDGET = 1000
PR_SIZE_TOP = 10
# Over-budget PRs opened before the gate (docs/garden/decisions.md). CI passes
# the trusted PR number; only these skip the decisions-diff requirement.
PR_SIZE_GRANDFATHERED = {43, 46, 51, 54, 55, 56}


def _size_counted(path):
    if path.startswith(("docs/", "vendor/", "bench/", "benches/")):
        return False
    parts = path.split("/")
    if parts[-1] == "Cargo.lock":
        return False
    if any(seg in ("tests", "benches", "fixtures", "fixture") for seg in parts[:-1]):
        return False
    name = parts[-1]
    if name == "tests.rs" or (name.endswith(".rs") and (name.startswith("tests_") or name.endswith("_tests.rs"))):
        return False
    if "fixture" in name:
        return False
    return True


def _parse_numstat_z(raw):
    """{path: added+deleted} from `git diff --numstat -z` output (bytes in, NUL-split).

    `-z` disables Git's quoting, so non-ASCII paths arrive raw instead of
    `"docs/caf\303\251.md"` and the exclusion filter sees the real path.
    Binary files report `- -` and are skipped (uncountable).
    """
    counts = {}
    for record in raw.split(b"\0"):
        if not record.strip():
            continue
        try:
            added, deleted, path = record.split(b"\t", 2)
            total = int(added) + int(deleted)
        except ValueError:
            continue
        counts[path.decode("utf-8", "surrogateescape")] = total
    return counts


def check_pr_size():
    base_ref = os.environ.get("BASE", "origin/main")
    strict = os.environ.get("PR_SIZE_STRICT") == "1"
    exception = os.environ.get("PR_SIZE_EXCEPTION") == "1"
    pr_number = os.environ.get("PR_NUMBER", "")
    grandfathered = pr_number.isdigit() and int(pr_number) in PR_SIZE_GRANDFATHERED
    try:
        budget = int(os.environ.get("PR_SIZE_BUDGET", str(PR_SIZE_BUDGET)))
    except ValueError:
        # A bad budget falls back to the default; strict CI then still gates on it.
        print(
            f"guardrails: WARNING: bad PR_SIZE_BUDGET={os.environ.get('PR_SIZE_BUDGET')!r}; "
            f"using default {PR_SIZE_BUDGET}"
        )
        budget = PR_SIZE_BUDGET
    mb = git("merge-base", base_ref, "HEAD")
    if mb.returncode != 0:
        if strict:
            fail(f"PR size check cannot resolve base {base_ref}; fetch it or set BASE")
        else:
            print(f"guardrails: PR size check skipped (cannot resolve base {base_ref})")
        return
    # Measured at HEAD, not the worktree: the same commit reports the same
    # number in a clean or dirty checkout (the outgoing PR is what counts).
    diff = git("diff", "--numstat", "--no-renames", "-z", mb.stdout.strip(), "HEAD", "--", raw=True)
    if diff.returncode != 0:
        if strict:
            fail("PR size check cannot diff against the merge base")
        else:
            print(f"guardrails: PR size check skipped (cannot diff against the merge base)")
        return
    files = _parse_numstat_z(diff.stdout)
    counts = {p: n for p, n in files.items() if _size_counted(p)}
    total = sum(counts.values())
    if total <= budget:
        return
    top = sorted(counts.items(), key=lambda kv: kv[1], reverse=True)[:PR_SIZE_TOP]
    largest = ", ".join(f"{p} ({n})" for p, n in top)
    if not strict:
        print(
            f"guardrails: WARNING: PR touches {total} non-test lines (budget {budget}); "
            f"split by capability. Largest: {largest}"
        )
    elif exception:
        if "docs/garden/decisions.md" in files:
            print(
                f"guardrails: size exception: PR touches {total} non-test lines (budget {budget}); "
                f"the `size-exception` label and decisions.md entry allow it. Largest: {largest}"
            )
        elif grandfathered:
            print(
                f"guardrails: size exception: PR touches {total} non-test lines (budget {budget}); "
                f"PR #{pr_number} is on the grandfathered list (docs/garden/decisions.md). "
                f"Largest: {largest}"
            )
        else:
            fail(
                f"PR touches {total} non-test lines (budget {budget}) and has the `size-exception` "
                f"label, but `docs/garden/decisions.md` is unchanged; record why it cannot split. "
                f"Largest: {largest}"
            )
    else:
        fail(
            f"PR touches {total} non-test lines (budget {budget}); split by capability or "
            f"add the `size-exception` label with a docs/garden/decisions.md entry. "
            f"Largest: {largest}"
        )


# This checks our rustfmt source convention, not Rust syntax. Clippy supplies the
# type-aware wildcard check; tuple matches still require review (checklist #25).
# Keep one unconditional deny immediately before each step; no custom Rust lexer.
STEP = re.compile(r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:(?:async|const|unsafe)\s+)*fn\s+(?:[A-Za-z_][A-Za-z0-9_]*_)?step\b", re.M)
STEP_DENY = "#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]"


def check_exhaustive_steps(files):
    for path in files:
        if not (path.endswith(".rs") and path.startswith(("apps/", "crates/", "features/"))):
            continue
        lines = (ROOT / path).read_text().splitlines()
        for i, line in enumerate(lines):
            if STEP.match(line) and (i == 0 or lines[i - 1].strip() != STEP_DENY):
                fail(f"{path}:{i + 1}: `fn step` needs `{STEP_DENY}` immediately above it")


def main():
    check_packages()
    check_files(repo_files())
    check_pr_size()
    check_exhaustive_steps(repo_files())
    for p in problems:
        print(f"guardrails: {p}")
    print(f"guardrails: {'FAILED' if problems else 'ok'} ({len(problems)} problem(s))")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
