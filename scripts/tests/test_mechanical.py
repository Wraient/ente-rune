"""Local fixtures only: fake build trees, Git repos and OpenCode (no service)."""
import contextlib
import fcntl
import importlib.util
import io
import json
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
                              env={**{k: v for k, v in os.environ.items() if k != "DRY_RUN"}, "TARGET_DIR": str(self.root / "target"), "PRUNE_MAXSIZE": "1", **env}, cwd=self.root)

    def hashes(self):
        build = self.root / "target/debug/build/crate"
        for name, stamp in (("aaa", 1), ("bbb", 2)):
            path = build / name
            path.mkdir(parents=True)
            (path / "artifact").write_bytes(b"x" * 100)
            os.utime(path, (stamp, stamp))
        (self.root / "target/CACHEDIR.TAG").write_text("Signature: 8a477f597d28d172789f06886806bc55\n")
        for name in (".cargo-lock", ".cargo-build-lock"):
            (build.parent.parent / name).touch()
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
if sys.argv[1:3] == ['debug', 'config']:
    print(json.dumps([{'type': 'document', 'path': str(pathlib.Path.cwd() / 'opencode.json')}]))
    sys.exit(0)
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

    def review(self, task="fixture task", **env):
        return subprocess.run(["sh", str(self.root / "scripts/xreview.sh"), task],
                              env={**{k: v for k, v in self.git_env.items() if k not in ("CI", "GITHUB_ACTIONS")}, "BASE": "base", "PATH": str(self.root / "bin") + os.pathsep + os.environ["PATH"],
                                   "OPENCODE_CONFIG": "must not reach child", "XREVIEW_AUTHOR_MODEL": "openai/gpt-6.1-sol", **env}, capture_output=True, text=True)

    def test_review_allowlist_and_isolation(self):
        self.review_repo()
        result = self.review()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("XREVIEW-DONE: 0 findings", result.stdout)
        self.git("add", ".env")
        self.git("commit", "-qm", "credential fixture")
        result = self.review()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertNotIn("UNTRACKED_SENTINEL", result.stdout + result.stderr)

    def test_review_bad_ref_and_incomplete_answer_fail(self):
        self.review_repo()
        self.assertNotEqual(self.review(BASE="missing").returncode, 0)
        self.fake.write_text("#!/usr/bin/env python3\nimport json, pathlib, sys\n"
                             "if sys.argv[1:3] == ['debug', 'config']:\n"
                             "    print(json.dumps([{'path': str(pathlib.Path.cwd() / 'opencode.json')}]))\n"
                             "else:\n    pathlib.Path(" + repr(str(self.root / "run-reached")) + ").touch()\n    print('incomplete')\n")
        result = self.review()
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(result.stdout, "")
        self.assertTrue((self.root / "run-reached").exists())
        self.assertIn("missing completion marker", result.stderr)

    def test_review_refuses_temporary_directory_inside_checkout(self):
        self.review_repo()
        result = self.review(TMPDIR=str(self.root))
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("temporary review directory is inside the checkout", result.stderr)

    def test_prune_requires_cache_tag_and_rejects_empty_target(self):
        build = self.hashes()
        (self.root / "target/CACHEDIR.TAG").unlink()
        result = self.prune(DRY_RUN="0")
        self.assertNotEqual(result.returncode, 0)
        self.assertTrue((build / "aaa/artifact").exists())
        # A fake cargo prevents a regression from resolving the real shared cache.
        binary = self.root / "bin"
        binary.mkdir()
        cargo = binary / "cargo"
        cargo.write_text("#!/bin/sh\necho cargo-called >&2\nexit 99\n")
        cargo.chmod(0o755)
        result = self.prune(TARGET_DIR="", PATH=str(binary) + os.pathsep + os.environ["PATH"])
        self.assertNotEqual(result.returncode, 0)
        self.assertNotIn("cargo-called", result.stderr)

    def test_prune_relative_target_uses_caller_directory(self):
        self.hashes()
        result = self.prune(TARGET_DIR="target", PRUNE_MAXSIZE="1GB")
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_prune_dry_run_creates_no_locks_and_skips_unlocked_profile(self):
        build = self.hashes()
        for name in (".cargo-lock", ".cargo-build-lock"):
            (build.parent.parent / name).unlink()
        before = sorted(p.relative_to(self.root) for p in self.root.rglob("*"))
        result = self.prune()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(before, sorted(p.relative_to(self.root) for p in self.root.rglob("*")))
        self.assertNotIn("would delete", result.stdout)

    def test_prune_counts_allocated_blocks_and_hardlinks_once(self):
        build = self.hashes()
        artifact = build / "aaa/artifact"
        with artifact.open("wb") as stream:
            stream.truncate(16 * 1024 * 1024)
            stream.seek(16 * 1024 * 1024 - 1)
            stream.write(b"x")
        os.link(artifact, self.root / "target/debug/output")
        result = self.prune(PRUNE_MAXSIZE="1MB", DRY_RUN="0")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(artifact.exists(), result.stdout)
        self.assertNotIn("deleting /", result.stdout)

    def test_prune_deduplicates_non_sparse_hardlinks(self):
        build = self.hashes()
        artifact = build / "aaa/artifact"
        artifact.write_bytes(b"x" * (512 * 1024))
        for name in ("output-one", "output-two"):
            os.link(artifact, self.root / "target/debug" / name)
        result = self.prune(PRUNE_MAXSIZE="1MB", DRY_RUN="0")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(artifact.exists(), result.stdout)

    def test_prune_keeps_surviving_hardlink_charged_in_projection(self):
        build = self.hashes()
        os.link(build / "aaa/artifact", self.root / "target/debug/output")
        allocated = int(subprocess.check_output(["du", "-sk", str(self.root / "target")]).split()[0]) * 1024
        cap = allocated - (build / "aaa").stat().st_blocks * 512 - 1
        result = self.prune(PRUNE_MAXSIZE=str(cap))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("/aaa", result.stdout)
        self.assertIn("/bbb", result.stdout)

    def test_review_help_and_options_never_call_git_or_model(self):
        binary = self.root / "bin"
        binary.mkdir()
        for name in ("git", "opencode"):
            path = binary / name
            path.write_text("#!/bin/sh\necho unexpected-call >&2\nexit 99\n")
            path.chmod(0o755)
        for arg, expected in (("--help", 0), ("-h", 0), ("--unknown", 1)):
            result = subprocess.run([str(ROOT / "scripts/xreview.sh"), arg], capture_output=True, text=True,
                                    env={**os.environ, "PATH": str(binary) + os.pathsep + os.environ["PATH"]})
            self.assertEqual(result.returncode, expected, result.stderr)
            self.assertNotIn("unexpected-call", result.stderr)

    def test_review_includes_build_and_ci_text_omits_credentials(self):
        self.review_repo()
        for name in ("Cargo.toml", "Cargo.lock", ".github/workflows/ci.yml", ".githooks/pre-push",
                     "scripts/settings.json", "scripts/reference/rune-Cargo.toml", ".cargo/local.toml"):
            path = self.root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text("PRIVATE_CONFIG_SENTINEL" if name == ".cargo/local.toml" else "eligible build text")
        self.git("add", ".")
        self.git("commit", "-qm", "build fixtures")
        self.fake.write_text(self.fake.read_text().replace("assert 'UNTRACKED_SENTINEL' not in prompt",
                            "assert 'UNTRACKED_SENTINEL' not in prompt\nassert 'PRIVATE_CONFIG_SENTINEL' not in prompt\nassert 'eligible build text' in prompt"))
        result = self.review()
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_review_exports_magic_filenames_as_literal_paths(self):
        self.review_repo()
        for name, text in ((".cargo/local.toml", "PRIVATE_CONFIG_SENTINEL"),
                           (":(exclude)review.md", "LITERAL_REVIEW_SENTINEL")):
            path = self.root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text)
        self.git("add", ".")
        self.git("commit", "-qm", "magic path fixture")
        # Make the base include the ordinary source change, leaving only these
        # two new paths in the outgoing diff; otherwise a positive pathspec can
        # mask the all-exclusions regression.
        self.git("branch", "-f", "base", "HEAD~1")
        self.fake.write_text(self.fake.read_text().replace("assert 'tracked change' in prompt and 'fixture task' in prompt",
                            "assert 'LITERAL_REVIEW_SENTINEL' in prompt\nassert 'PRIVATE_CONFIG_SENTINEL' not in prompt"))
        result = self.review()
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_review_reports_safe_error_categories(self):
        self.review_repo()
        for diagnostic, category in (("Free usage limit reached", "usage limit"),
                                     ("Unauthorized API key", "auth"), ("DNS connection error", "network"),
                                     ("unexpected failure", "other")):
            self.fake.write_text("#!/usr/bin/env python3\nimport json, pathlib, sys\n"
                                 "if sys.argv[1:3] == ['debug', 'config']:\n"
                                 "    print(json.dumps([{'path': str(pathlib.Path.cwd() / 'opencode.json')}]))\n"
                                 "    sys.exit(0)\n"
                                 "print(" + repr(diagnostic + " PRIVATE_DIAGNOSTIC_SENTINEL") + ", file=sys.stderr)\nsys.exit(1)\n")
            result = self.review()
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(category, result.stderr)
            self.assertNotIn("PRIVATE_DIAGNOSTIC_SENTINEL", result.stdout + result.stderr)

    def test_review_refuses_same_author_model_and_accepts_override(self):
        self.review_repo()
        same = self.review(XREVIEW_AUTHOR_MODEL="deepseek-v4.1-flash-free")
        self.assertNotEqual(same.returncode, 0)
        self.fake.write_text(self.fake.read_text().replace("assert sys.stdin.read() == ''",
                             "assert sys.argv[sys.argv.index('-m') + 1] == 'opencode/fixture-reviewer'\nassert sys.stdin.read() == ''"))
        result = self.review(XREVIEW_MODEL="opencode/fixture-reviewer")
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_review_rejects_external_system_configuration_source(self):
        self.review_repo()
        self.fake.write_text("""#!/usr/bin/env python3
import json, sys
if sys.argv[1:3] == ['debug', 'config']:
    print(json.dumps([{'type':'directory', 'path':'/etc/opencode'}]))
else:
    print('unexpected model call')
    print('XREVIEW-DONE: 0 findings')
""")
        result = self.review()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("configuration", result.stderr)
        self.assertNotIn("unexpected model call", result.stdout)

    def test_guard_catches_named_steps_and_function_qualifiers(self):
        spec = importlib.util.spec_from_file_location("guardrails", ROOT / "scripts/guardrails.py")
        guard = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(guard)
        path = self.root / "features/example.rs"
        path.parent.mkdir()
        path.write_text("const fn midnight_step() {}\npub(crate) unsafe fn thumb_step() {}\nasync fn interaction_step() {}\n")
        guard.ROOT = self.root
        guard.check_exhaustive_steps(["features/example.rs"])
        self.assertEqual(len(guard.problems), 3)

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

    def test_pr_size_gate_warn_only_strict_and_exception(self):
        spec = importlib.util.spec_from_file_location("guardrails", ROOT / "scripts/guardrails.py")
        guard = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(guard)
        saved_root = guard.ROOT
        self.git("init", "-q")
        self.git("config", "user.email", "fixture@example.invalid")
        self.git("config", "user.name", "Fixture")
        (self.root / "README.md").write_text("base\n")
        self.git("add", ".")
        self.git("commit", "-qm", "base")
        self.git("branch", "base")
        source = self.root / "crates/a/src/lib.rs"
        source.parent.mkdir(parents=True)
        source.write_text("line\n" * 11)
        # A binary row is uncountable (`- -` in --numstat), even in strict mode.
        (self.root / "crates/a/binary.png").write_bytes(b"\x00\x01binary")
        self.git("add", ".")
        self.git("commit", "-qm", "over budget")
        guard.ROOT = self.root

        # guard.git() inherits os.environ, so isolate measurement like every other
        # fixture git call: no ambient GIT_* variables, no system/global config.
        saved_env = os.environ.copy()
        try:
            os.environ.clear()
            os.environ.update(self.git_env, BASE="base", PR_SIZE_BUDGET="10")
            # Each case below selects its own mode; never inherit one from the runner.
            os.environ.pop("PR_SIZE_STRICT", None)
            os.environ.pop("PR_SIZE_EXCEPTION", None)
            os.environ.pop("PR_NUMBER", None)

            # Local default: warns (binary excluded from the count), never fails.
            out = io.StringIO()
            guard.problems.clear()
            with contextlib.redirect_stdout(out):
                guard.check_pr_size()
            self.assertEqual(guard.problems, [])
            self.assertIn("WARNING", out.getvalue())
            self.assertIn("PR touches 11 non-test lines", out.getvalue())

            # Local bad base stays a printed skip.
            os.environ["BASE"] = "missing"
            out = io.StringIO()
            guard.problems.clear()
            with contextlib.redirect_stdout(out):
                guard.check_pr_size()
            self.assertEqual(guard.problems, [])
            self.assertIn("skipped", out.getvalue())

            # CI strict: over budget fails and a bad base fails closed.
            os.environ["BASE"] = "base"
            os.environ["PR_SIZE_STRICT"] = "1"
            guard.problems.clear()
            with contextlib.redirect_stdout(io.StringIO()):
                guard.check_pr_size()
            self.assertEqual(len(guard.problems), 1)
            self.assertIn("PR touches 11 non-test lines", guard.problems[0])

            os.environ["BASE"] = "missing"
            guard.problems.clear()
            with contextlib.redirect_stdout(io.StringIO()):
                guard.check_pr_size()
            self.assertEqual(len(guard.problems), 1)
            self.assertIn("cannot resolve base", guard.problems[0])

            # The label alone is not enough: the same diff must record the reason.
            os.environ["BASE"] = "base"
            os.environ["PR_SIZE_EXCEPTION"] = "1"
            guard.problems.clear()
            with contextlib.redirect_stdout(io.StringIO()):
                guard.check_pr_size()
            self.assertEqual(len(guard.problems), 1)
            self.assertIn("docs/garden/decisions.md", guard.problems[0])

            # The documented grandfathered PRs skip the entry requirement.
            os.environ["PR_NUMBER"] = "43"
            out = io.StringIO()
            guard.problems.clear()
            with contextlib.redirect_stdout(out):
                guard.check_pr_size()
            self.assertEqual(guard.problems, [])
            self.assertIn("grandfathered", out.getvalue())

            os.environ["PR_NUMBER"] = "999"
            guard.problems.clear()
            with contextlib.redirect_stdout(io.StringIO()):
                guard.check_pr_size()
            self.assertEqual(len(guard.problems), 1)
            os.environ.pop("PR_NUMBER")

            decisions = self.root / "docs/garden/decisions.md"
            decisions.parent.mkdir(parents=True)
            decisions.write_text("## Size exception\n")
            self.git("add", ".")
            self.git("commit", "-qm", "record the size exception")
            out = io.StringIO()
            guard.problems.clear()
            with contextlib.redirect_stdout(out):
                guard.check_pr_size()
            self.assertEqual(guard.problems, [])
            self.assertIn("size exception", out.getvalue())

            # At the budget line strict mode passes.
            os.environ["PR_SIZE_BUDGET"] = "11"
            os.environ.pop("PR_SIZE_EXCEPTION")
            guard.problems.clear()
            with contextlib.redirect_stdout(io.StringIO()):
                guard.check_pr_size()
            self.assertEqual(guard.problems, [])
        finally:
            guard.ROOT = saved_root
            os.environ.clear()
            os.environ.update(saved_env)

    def test_vendor_patch_failure_preserves_existing_crates(self):
        self.git("init", "-q")
        self.git("config", "user.email", "fixture@example.invalid")
        self.git("config", "user.name", "Fixture")
        for name in ("core", "accounts", "collections", "photos", "assets", "exif", "location", "vecdb"):
            crate = self.root / "rust/crates" / name
            (crate / "src").mkdir(parents=True)
            (crate / "Cargo.toml").write_text('[package]\nname = "fixture-' + name + '"\nversion = "0.1.0"\n')
        login = self.root / "rust/crates/accounts/src/login.rs"
        login.write_text("// incompatible upstream fixture\n")
        (self.root / "rust/Cargo.toml").write_text("[workspace]\n")
        # Fixture base for the stream patch: the staged core manifest and crypto module must
        # accept the random-access hunk, like the login fixture accepts the snapshot hunk.
        # Committed with the incompatible revision so both script runs archive it.
        core_manifest = self.root / "rust/crates/core/Cargo.toml"
        core_manifest.write_text('[package]\nname = "ente-core"\nedition.workspace = true\n\n[dependencies]\nargon2.workspace = true\nbase64 = { version = "0.23.1", default-features = false, features = ["std"] }\nblake2b_simd = "1.0.5"\nchacha20poly1305 = { version = "0.11.0", default-features = false, features = ["zeroize"] }\ncrypto_secretbox = { version = "0.1.0", default-features = false, features = ["alloc", "salsa20"] }\ncrypto_secretstream = "=0.2.0"\ngetrandom.workspace = true\nhmac.workspace = true\nhpke = { version = "0.15.1", default-features = false, features = ["alloc", "chacha", "getrandom", "mlkem", "x25519"] }\nlog.workspace = true\nmd-5.workspace = true\nrand_core_06 = { package = "rand_core", version = "0.6.0", features = ["getrandom"] }\nreqwest = { workspace = true, features = ["http2", "charset", "system-proxy", "json", "rustls-tls-native-roots", "rustls-tls-webpki-roots"] }\nsalsa20 = "0.10.0"\nserde.workspace = true\nserde_json.workspace = true\nsha1.workspace = true\nsha2.workspace = true\nsubtle.workspace = true\nthiserror.workspace = true\nx25519-dalek = { version = "3.0.0", features = ["static_secrets"] }\nzeroize.workspace = true\n\n[dev-dependencies]\nmockito.workspace = true\n\n[lints]\nworkspace = true\n')
        crypto_mod = self.root / "rust/crates/core/src/crypto/mod.rs"
        crypto_mod.parent.mkdir(parents=True, exist_ok=True)
        crypto_mod.write_text("pub mod aead;\npub mod argon;\npub mod blob;\npub mod hash;\npub mod hpke;\npub mod kdf;\npub mod sealed;\npub mod secretbox;\npub mod stream;\n")
        self.git("add", ".")
        self.git("commit", "-qm", "incompatible upstream")
        project = self.root / "app"
        (project / "scripts/patches").mkdir(parents=True)
        script = project / "scripts/vendor-ente.sh"
        script.write_bytes((ROOT / "scripts/vendor-ente.sh").read_bytes())
        (project / "scripts/patches/ente-login-snapshot.patch").write_bytes((ROOT / "scripts/patches/ente-login-snapshot.patch").read_bytes())
        (project / "scripts/patches/ente-login-recovery.patch").write_bytes((ROOT / "scripts/patches/ente-login-recovery.patch").read_bytes())
        (project / "scripts/patches/ente-login-two-factor-recovery.patch").write_bytes((ROOT / "scripts/patches/ente-login-two-factor-recovery.patch").read_bytes())
        (project / "scripts/patches/ente-stream-random-access.patch").write_bytes((ROOT / "scripts/patches/ente-stream-random-access.patch").read_bytes())
        sentinel = project / "vendor/ente/accounts/keep"
        sentinel.parent.mkdir(parents=True)
        sentinel.write_text("preserve current vendor tree")
        result = subprocess.run(["bash", str(script), "HEAD"], cwd=project, capture_output=True, text=True,
                                env={**self.git_env, "ENTE_UPSTREAM_DIR": str(self.root)})
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("patch", result.stderr)
        self.assertEqual(sentinel.read_text(), "preserve current vendor tree")

        # A compatible revision follows the same staged path and publishes the patch.
        # Fixed unpatched context: independent of branch refs and safe after merge.
        login.write_text(
            "use crate::{\n"
            "    AccountSecrets, AccountsClient, AuthenticatedAccount, Error, Result,\n"
            "    auth::{self, KeyAttributes, SrpAttributes, derive_kek, get_recovery_key, payload},\n"
            "    models::AuthResponse,\n"
            "    security,\n"
            "};\n"
            "\n"
            "pub enum LoginStep {\n"
            "    EmailCode,\n"
            "    Password,\n"
            "    SecondFactor { totp: bool, passkey: bool },\n"
            "    Complete(Box<AuthenticatedAccount>),\n"
            "}\n"
            "\n"
            "enum State {\n"
            "    EmailCode,\n"
            "    Password(Option<AuthResponse>),\n"
            "    SecondFactor {\n"
            "        response: AuthResponse,\n"
            "        kek: Option<SecretVec>,\n"
            "    },\n"
            "    Complete,\n"
            "}\n"
            "\n"
            "pub struct LoginFlow {\n"
            "    email: String,\n"
            "    attributes: Option<SrpAttributes>,\n"
            "    state: State,\n"
            "}\n"
            "\n"
            "impl LoginFlow {\n"
            "    pub async fn start(client: &AccountsClient, email: String) -> Result<(Self, LoginStep)> {\n"
            "    pub async fn submit_code(&mut self, client: &AccountsClient, code: &str) -> Result<LoginStep> {\n"
            "        let (response, kek) = match &self.state {\n"
            "            State::EmailCode => (client.verify_email(&self.email, code, None).await?, None),\n"
            "            State::SecondFactor { response, kek } => {\n"
            "                let id = response\n"
            "                    .get_two_factor_session_id()\n"
            "                    .ok_or_else(|| Error::InvalidInput(\"Authenticator code is not expected\".into()))?;\n"
            "            }\n"
            "        };\n"
            "    }\n"
            "\n"
            "    pub async fn poll_passkey(&mut self, client: &AccountsClient) -> Result<Option<LoginStep>> {\n"
            "        let response = self.passkey_response()?;\n"
            "        let id = response\n"
            "            .passkey_session_id\n"
            "            .as_deref()\n"
            "            .ok_or(Error::MissingField(\"passkeySessionID\"))?;\n"
            "        let Some(verified) = client.check_passkey_status(id).await? else {\n"
            "            return Ok(None);\n"
            "        };\n"
            "        let kek = match &self.state {\n"
            "            State::SecondFactor { kek, .. } => kek.as_ref().map(|key| SecretVec::new(key.to_vec())),\n"
            "            _ => None,\n"
            "        };\n"
            "        self.advance(verified, kek).map(Some)\n"
            "    }\n"
            "\n"
            "    fn passkey_response(&self) -> Result<&AuthResponse> {\n"
            "        match &self.state {\n"
            "            State::SecondFactor { response, .. } if response.is_passkey_required() => Ok(response),\n"
            "            _ => Err(Error::InvalidInput(\"Passkey is not expected\".into())),\n"
            "        }\n"
            "    }\n"
            "\n"
            "    fn advance(&mut self, response: AuthResponse, kek: Option<SecretVec>) -> Result<LoginStep> {\n"
            "        let totp = response.is_mfa_required();\n"
            "        let passkey = response.is_passkey_required();\n"
        )
        # Fixed unpatched context for the recovery hunk: the import block and the
        # join that builds the intermediate key copy the patch wraps in Zeroizing.
        recovery = self.root / "rust/crates/accounts/src/auth/recovery.rs"
        recovery.parent.mkdir(parents=True)
        recovery.write_text(
            "use bip39::{Language, Mnemonic};\n"
            "\n"
            "use ente_core::b64;\n"
            "use ente_core::crypto::{self, Key, SecretVec, secretbox};\n"
            "\n"
            "use super::KeyAttributes;\n"
            "use crate::error::{Error, Result};\n"
            "\n"
            "// Accept 24-word English BIP-39 mnemonics and legacy hex recovery keys.\n"
            "pub fn recovery_key_from_mnemonic_or_hex(recovery_key_mnemonic_or_hex: &str) -> Result<SecretVec> {\n"
            "    let trimmed_input = recovery_key_mnemonic_or_hex\n"
            "        .split_whitespace()\n"
            "        .map(str::trim)\n"
            "        .filter(|part| !part.is_empty())\n"
            "        .collect::<Vec<_>>()\n"
            "        .join(\" \");\n"
            "\n"
            "    let recovery_key = SecretVec::new(if trimmed_input.contains(' ') {\n"
            "        if trimmed_input.split(' ').count() != 24 {\n"
            "            return Err(Error::MalformedRecoveryKey);\n"
            "        }\n"
            "\n"
            "        let mnemonic = Mnemonic::parse_in_normalized(Language::English, &trimmed_input)\n"
            "            .map_err(|_| Error::MalformedRecoveryKey)?;\n"
            "        mnemonic.to_entropy()\n"
            "    } else {\n"
            "        hex::decode(&trimmed_input).map_err(|_| Error::MalformedRecoveryKey)?\n"
            "    });\n"
            "\n"
            "    if recovery_key.len() != 32 {\n"
        )
        (self.root / "LICENSE").write_text("fixture license\n")
        (self.root / "rust/clippy.toml").write_text("# fixture\n")
        self.git("add", "rust", "LICENSE")
        self.git("commit", "-qm", "compatible upstream")
        result = subprocess.run(["bash", str(script), "HEAD"], cwd=project, capture_output=True, text=True,
                                env={**self.git_env, "ENTE_UPSTREAM_DIR": str(self.root)})
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse(sentinel.exists())
        self.assertIn("pub fn snapshot", (sentinel.parent / "src/login.rs").read_text())
        self.assertIn("pub fn recover_with_key", (sentinel.parent / "src/login.rs").read_text())
        self.assertIn("pub async fn start_two_factor_recovery", (sentinel.parent / "src/login.rs").read_text())
        self.assertIn("pub async fn finish_two_factor_recovery", (sentinel.parent / "src/login.rs").read_text())
        staged_recovery = sentinel.parent / "src/auth/recovery.rs"
        self.assertIn("Zeroizing<String>", staged_recovery.read_text())
        staged_core = project / "vendor/ente/core/src/crypto/random_access.rs"
        self.assertIn("pub fn decrypt_chunk", staged_core.read_text())


if __name__ == "__main__":
    unittest.main()
