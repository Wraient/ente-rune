"""Local fixtures only: fake build trees, Git repos and OpenCode (no service)."""
import fcntl
import importlib.util
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]


class MechanicalTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.git_env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
        self.git_env.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull)

    def prune(self, **env):
        return subprocess.run([str(ROOT / "scripts/prune-target.sh")], capture_output=True, text=True,
                              env={**{k: v for k, v in os.environ.items() if k != "DRY_RUN"}, "TARGET_DIR": str(self.root / "target"), "PRUNE_MAXSIZE": "1", **env})

    def hashes(self):
        build = self.root / "target/debug/build/crate"
        for name, stamp in (("aaa", 1), ("bbb", 2)):
            path = build / name
            path.mkdir(parents=True)
            (path / "artifact").write_bytes(b"x" * 100)
            os.utime(path, (stamp, stamp))
        return build

    def test_prune_defaults_to_dry_run_and_orders_oldest_first(self):
        build = self.hashes()
        result = self.prune()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue((build / "aaa/artifact").exists())
        self.assertLess(result.stdout.index("/aaa"), result.stdout.index("/bbb"))
        self.assertIn("dry run", result.stdout)

    def test_prune_delete_stays_inside_target_and_skips_symlinks(self):
        build = self.hashes()
        outside = self.root / "outside"
        outside.mkdir()
        (outside / "sentinel").write_text("keep")
        (build / "ccc").symlink_to(outside, target_is_directory=True)
        (self.root / "target/release").symlink_to(outside, target_is_directory=True)
        result = self.prune(DRY_RUN="0")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse((build / "aaa").exists())
        self.assertEqual((outside / "sentinel").read_text(), "keep")
        self.assertEqual(list(outside.iterdir()), [outside / "sentinel"])

    def test_prune_under_cap_and_bad_options(self):
        self.hashes()
        result = self.prune(PRUNE_MAXSIZE="1GB")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertNotIn("would delete", result.stdout)
        self.assertNotEqual(self.prune(PRUNE_MAXSIZE="bogus").returncode, 0)
        self.assertNotEqual(self.prune(DRY_RUN="bogus").returncode, 0)
        self.assertNotEqual(self.prune(TARGET_DIR=str(self.root / "missing")).returncode, 0)

    def test_prune_refuses_cargo_lock(self):
        self.hashes()
        with (self.root / "target/debug/.cargo-build-lock").open("w") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            self.assertEqual(self.prune(DRY_RUN="0").returncode, 3)
        self.assertTrue((self.root / "target/debug/build/crate/aaa").exists())

    def git(self, *args):
        return subprocess.check_output(["git", "-c", "commit.gpgSign=false", "-c", "core.hooksPath=" + os.devnull, *args],
                                       cwd=self.root, env=self.git_env, stderr=subprocess.DEVNULL)

    def review_repo(self):
        self.git("init", "-q")
        self.git("config", "user.email", "fixture@example.invalid")
        self.git("config", "user.name", "Fixture")
        for path in ("AGENTS.md", "docs/garden/review-checklist.md", "docs/garden/decisions.md"):
            target = self.root / path
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text("fixture rules\n")
        (self.root / "scripts").mkdir()
        (self.root / "scripts/xreview.sh").write_bytes((ROOT / "scripts/xreview.sh").read_bytes())
        self.git("add", ".")
        self.git("commit", "-qm", "base")
        self.git("branch", "base")
        (self.root / "scripts/change.py").write_text("print('tracked change')\n")
        self.git("add", ".")
        self.git("commit", "-qm", "change")
        binary = self.root / "bin"
        binary.mkdir()
        fake = binary / "opencode"
        fake.write_text("""#!/usr/bin/env python3
import json, os, pathlib, sys
assert sys.stdin.read() == ''
assert json.loads(pathlib.Path('opencode.json').read_text())['permission'] == {'*': 'deny'}
assert os.environ['HOME'] == str(pathlib.Path.cwd())
assert os.environ['OPENCODE_CONFIG'] == str(pathlib.Path.cwd() / 'opencode.json')
assert os.environ['OPENCODE_DISABLE_PROJECT_CONFIG'] == '1'
prompt = pathlib.Path(sys.argv[sys.argv.index('-f') + 1]).read_text()
assert 'tracked change' in prompt and 'fixture task' in prompt
assert 'UNTRACKED_SENTINEL' not in prompt
print('XREVIEW-DONE: 0 findings')
""")
        fake.chmod(0o755)
        self.fake = fake
        (self.root / ".env").write_text("UNTRACKED_SENTINEL")

    def review(self, **env):
        return subprocess.run(["sh", str(self.root / "scripts/xreview.sh"), "fixture task"],
                              env={**{k: v for k, v in self.git_env.items() if k not in ("CI", "GITHUB_ACTIONS")}, "BASE": "base", "PATH": str(self.root / "bin") + os.pathsep + os.environ["PATH"],
                                   "OPENCODE_CONFIG": "must not reach child", **env}, capture_output=True, text=True)

    def test_review_allowlist_and_isolation(self):
        self.review_repo()
        result = self.review()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("XREVIEW-DONE: 0 findings", result.stdout)
        self.git("add", ".env")
        self.git("commit", "-qm", "credential fixture")
        result = self.review()
        self.assertNotEqual(result.returncode, 0)
        self.assertNotIn("UNTRACKED_SENTINEL", result.stdout + result.stderr)

    def test_review_bad_ref_and_incomplete_answer_fail(self):
        self.review_repo()
        self.assertNotEqual(self.review(BASE="missing").returncode, 0)
        self.fake.write_text("#!/bin/sh\necho incomplete\n")
        result = self.review()
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(result.stdout, "")

    def test_review_refuses_temporary_directory_inside_checkout(self):
        self.review_repo()
        result = self.review(TMPDIR=str(self.root))
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("temporary review directory is inside the checkout", result.stderr)

    def test_step_attribute_and_pr_size_paths(self):
        spec = importlib.util.spec_from_file_location("guardrails", ROOT / "scripts/guardrails.py")
        guard = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(guard)
        path = self.root / "features/example.rs"
        path.parent.mkdir()
        path.write_text("pub fn step(state: &State, event: Event) {}\n")
        guard.ROOT = self.root
        guard.check_exhaustive_steps(["features/example.rs"])
        self.assertEqual(len(guard.problems), 1)
        guard.problems.clear()
        path.write_text("#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]\npub fn step(state: &State, event: Event) {}\n")
        guard.check_exhaustive_steps(["features/example.rs"])
        self.assertEqual(guard.problems, [])
        self.assertEqual(guard._parse_numstat_z(b"3\t2\tscripts/a.py\0-\t-\timage.png\0"), {"scripts/a.py": 5})
        for name in ("docs/a.md", "vendor/a.rs", "crates/a/tests/a.rs", "crates/a/src/tests.rs"):
            self.assertFalse(guard._size_counted(name))
        self.assertTrue(guard._size_counted("crates/a/src/lib.rs"))


if __name__ == "__main__":
    unittest.main()
