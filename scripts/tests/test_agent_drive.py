"""Wrapper-only tests for scripts/agent-drive: no driver binary needed."""
import importlib.util
import io
import stat
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]


def load_driver():
    from importlib.machinery import SourceFileLoader
    path = str(ROOT / "scripts" / "agent-drive")
    spec = importlib.util.spec_from_file_location("agent_drive", path, loader=SourceFileLoader("agent_drive", path))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


agent_drive = load_driver()


class FakeProc:
    """A canned driver: records commands, answers from the reply function."""

    def __init__(self):
        self.received = []


class AgentDriveTests(unittest.TestCase):
    def test_binary_without_a_path_is_an_error_not_a_crash(self):
        with mock.patch("sys.stderr", io.StringIO()):
            self.assertEqual(agent_drive.main(["--binary"]), 2)

    def test_run_script_reports_a_driver_that_dies_mid_script(self):
        with tempfile.TemporaryDirectory() as temp:
            script = Path(temp) / "s.jsonl"
            script.write_text('{"cmd": "tree"}\n{"cmd": "state"}\n', encoding="utf-8")
            # /bin/true exits at once: stdout closes, so send() raises RuntimeError.
            proc = subprocess.Popen(
                ["/bin/true"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, bufsize=1,
            )
            try:
                failure = agent_drive.run_script(proc, str(script))
            finally:
                try:
                    proc.stdin.close()
                except BrokenPipeError:
                    pass
                proc.stdout.close()
                proc.wait()
            self.assertIn("driver died", failure)

    def test_run_script_reports_garbage_replies(self):
        with tempfile.TemporaryDirectory() as temp:
            script = Path(temp) / "s.jsonl"
            script.write_text('{"cmd": "tree"}\n', encoding="utf-8")
            garbage = Path(temp) / "garbage.sh"
            garbage.write_text('#!/bin/sh\necho "not json"\n', encoding="utf-8")
            garbage.chmod(garbage.stat().st_mode | stat.S_IEXEC)
            proc = subprocess.Popen(
                [str(garbage)], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, bufsize=1,
            )
            try:
                failure = agent_drive.run_script(proc, str(script))
            finally:
                try:
                    proc.stdin.close()
                except BrokenPipeError:
                    pass
                proc.stdout.close()
                proc.wait()
            self.assertIn("driver died", failure)

    def test_repl_stops_after_a_successful_quit(self):
        proc = FakeProc()

        def fake_send(proc, command):
            proc.received.append(command)
            return {"ok": True}

        with mock.patch.object(agent_drive, "send", side_effect=fake_send):
            with mock.patch.object(sys, "stdin", io.StringIO('{"cmd": "quit"}\n{"cmd": "tree"}\n')):
                with mock.patch("sys.stdout", io.StringIO()):
                    failed = agent_drive.repl(proc)
        self.assertFalse(failed)
        self.assertEqual([c["cmd"] for c in proc.received], ["quit"])

    def test_repl_reports_a_failed_quit_and_keeps_reading(self):
        proc = FakeProc()

        def fake_send(proc, command):
            proc.received.append(command)
            return {"ok": command["cmd"] != "quit"}

        with mock.patch.object(agent_drive, "send", side_effect=fake_send):
            with mock.patch.object(sys, "stdin", io.StringIO('{"cmd": "quit"}\n{"cmd": "tree"}\n')):
                with mock.patch("sys.stdout", io.StringIO()):
                    failed = agent_drive.repl(proc)
        self.assertFalse(failed)
        self.assertEqual([c["cmd"] for c in proc.received], ["quit", "tree"])


if __name__ == "__main__":
    unittest.main()
