#!/usr/bin/env python3
"""Tiny fixture test for bench/proctree.py and bench/xprobe.py.

Covers exactly what the benchmark relies on:
 1. proctree lists a live tree including a zombie (genuine 0, not NA),
    prints a TOTAL line, and exits 0;
 2. a live double-forked (reparented) daemon is found through --cgroup;
 3. error = unknown: bad cgroup path exits 2, unreadable fields print NA
    rather than 0, missing pids are skipped;
 4. the XErrorEvent layout matches native Xlib (regression test for the
    error_code offset);
 5. xprobe lists a mapped window (one-shot and --wait) and exits 2 when
    the display cannot be opened;
 6. the profile guard treats only allowlisted direct children as Ente
    profile roots: unrelated *ente*-named paths are ignored, while symlinked
    roots, root removal and changes inside roots still reject.

CPU is intentionally untested here: the benchmark's only CPU source is
the systemd scope's cpu.stat, not these probes.

Stdlib only. Run: python3 -I bench/tests/test_helpers.py
Exit 0 when everything passes, 1 on the first failure; SKIP lines are
for missing optional tools (Xvnc, systemd), never for real assertions.
"""

import ctypes
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
PROCTREE = os.path.join(REPO, "proctree.py")
XPROBE = os.path.join(REPO, "xprobe.py")


def run(*argv, display=None):
    env = dict(os.environ)
    if display is None:
        env.pop("DISPLAY", None)
    else:
        env["DISPLAY"] = display
    return subprocess.run(
        [sys.executable, "-I", *argv],
        capture_output=True,
        text=True,
        env=env,
        timeout=120,
    )


def check(name, cond, detail=""):
    print(f"{'ok' if cond else 'FAIL'}: {name}" + (f" ({detail})" if detail and not cond else ""))
    if not cond:
        sys.exit(1)


def wait_for(path, marker, timeout=60):
    """Poll a fixture info file for `marker` (explicit readiness checkpoint)."""
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            with open(path) as f:
                if marker in f.read():
                    return True
        except OSError:
            pass
        time.sleep(0.1)
    return False


def kill_tree(proc):
    """Signal the fixture's whole process group, not just the direct child."""
    try:
        os.killpg(proc.pid, signal.SIGKILL)
    except (ProcessLookupError, PermissionError):
        pass
    try:
        proc.wait(timeout=30)
    except subprocess.TimeoutExpired:
        pass


def total_of(output):
    for line in output.splitlines():
        if line.startswith("TOTAL "):
            parts = line.split()
            return {"rss": parts[1], "pss": parts[2], "procs": int(parts[3])}
    return None


# A parent with a sleeper and an unreaped quick exiter (zombie at
# snapshot time). The parent waits for the child's exit without reaping
# it (waitid WEXITED|WNOWAIT leaves the zombie in place), records the
# zombie's pid, and only then signals readiness — so the snapshot below
# provably exercises zombie handling, not a lucky race.
TREE_A = (
    "import os, time, sys\n"
    "info = open(sys.argv[1], 'w')\n"
    "r1 = os.fork()\n"
    "if r1 == 0:\n"
    "    time.sleep(30)\n"
    "    os._exit(0)\n"
    "r2 = os.fork()\n"
    "if r2 == 0:\n"
    "    os._exit(0)\n"
    "os.waitid(os.P_PID, r2, os.WEXITED | os.WNOWAIT)\n"
    "info.write(f'zombie={r2}\\n')\n"
    "info.write('ready=yes\\n')\n"
    "info.close()\n"
    "time.sleep(30)\n"
)

# A parent with a sleeper and a live double-forked daemon grandchild (the
# middle process exits, so the grandchild is reparented away). PIDs go to
# argv[1] for the cgroup assertions.
TREE_B = (
    "import os, time, sys\n"
    "info = open(sys.argv[1], 'w')\n"
    "info.write(f'parent={os.getpid()}\\n')\n"
    "r1 = os.fork()\n"
    "if r1 == 0:\n"
    "    time.sleep(30)\n"
    "    os._exit(0)\n"
    "info.write(f'sleeper={r1}\\n')\n"
    "r2 = os.fork()\n"
    "if r2 == 0:\n"
    "    g = os.fork()\n"
    "    if g == 0:\n"
    "        time.sleep(30)\n"
    "        os._exit(0)\n"
    "    info.write(f'daemon={g}\\n')\n"
    "    info.flush()\n"
    "    os._exit(0)\n"
    "os.waitpid(r2, 0)\n"
    "info.write('ready=yes\\n')\n"
    "info.close()\n"
    "time.sleep(30)\n"
)


def main():
    stubs = run(os.path.join(REPO, "tests", "test_compare_stubs.py"))
    check("comparison shell/error fixtures", stubs.returncode == 0, stubs.stdout + stubs.stderr)
    tmp_a = tempfile.mkdtemp(prefix="bench-tree-a-")
    try:
        info_a = os.path.join(tmp_a, "ready")
        hook_a = Path(tmp_a, "imported-hook")
        Path(tmp_a, "sitecustomize.py").write_text(f"from pathlib import Path; Path({str(hook_a)!r}).touch()")
        env_a = dict(os.environ, PYTHONPATH=tmp_a)
        a = subprocess.Popen(
            [sys.executable, "-I", "-c", TREE_A, info_a], start_new_session=True, env=env_a,
        )
        try:
            check("tree-A ready checkpoint", wait_for(info_a, "ready=yes"),
                  "fixture never signaled startup")
            got = {}
            try:
                with open(info_a) as f:
                    for line in f:
                        k, _, v = line.strip().partition("=")
                        got[k] = v
            except OSError:
                pass
            check("tree-A child ignores ambient Python imports", not hook_a.exists())
            check("tree-A zombie pid recorded", got.get("zombie", "").isdigit(), repr(got))
            p = run(PROCTREE, str(a.pid))
            check("proctree exit 0 with a zombie present", p.returncode == 0, p.stderr[-300:])
            t = total_of(p.stdout)
            check("proctree TOTAL line", t is not None, p.stdout[-300:])
            check("proctree counts zombie as a process", t["procs"] >= 3, f"procs={t['procs']}")
            check("snapshot contains the zombie itself as 0 0",
                  any(ln.split()[:3] == [got["zombie"], "0", "0"] for ln in p.stdout.splitlines()),
                  p.stdout[-500:])
            check("proctree RSS numeric and nonzero", t["rss"] not in ("NA", "0"), f"rss={t['rss']}")
            check("no NA fields in a healthy tree", "NA" not in p.stdout, p.stdout[-300:])
        finally:
            kill_tree(a)
    finally:
        shutil.rmtree(tmp_a, ignore_errors=True)

    # cgroup mode: the reparented daemon is still found.
    if shutil.which("systemd-run") is None or shutil.which("systemctl") is None:
        print("SKIP: cgroup grandchild test (no systemd)")
    else:
        tmp = tempfile.mkdtemp(prefix="bench-tree-")
        info = os.path.join(tmp, "pids")
        unit = f"bench-test-{os.getpid()}.scope"
        hook_b = Path(tmp, "imported-hook")
        Path(tmp, "sitecustomize.py").write_text(f"from pathlib import Path; Path({str(hook_b)!r}).touch()")
        env_b = dict(os.environ, PYTHONPATH=tmp)
        proc = subprocess.Popen(
            ["systemd-run", "--user", "--scope", "--quiet",
             "--collect", f"--unit={unit}", "--", sys.executable, "-I", "-c", TREE_B, info], env=env_b,
        )
        try:
            pids = {}
            deadline = time.time() + 15
            while time.time() < deadline:
                try:
                    with open(info) as f:
                        for line in f:
                            k, _, v = line.strip().partition("=")
                            pids[k] = v
                except OSError:
                    pass
                if pids.get("ready") == "yes":
                    break
                time.sleep(0.2)
            check("scope child ignores ambient Python imports", not hook_b.exists())
            check("scope tree started", pids.get("ready") == "yes", repr(pids))
            cg = subprocess.run(
                ["systemctl", "--user", "show", unit, "-p", "ControlGroup", "--value"],
                capture_output=True, text=True, timeout=30,
            ).stdout.strip()
            check("scope cgroup found", bool(cg), unit)
            c = run(PROCTREE, "--cgroup", "/sys/fs/cgroup" + cg)
            check("cgroup snapshot exit 0", c.returncode == 0, c.stderr[-300:])
            ct = total_of(c.stdout)
            check("cgroup TOTAL line", ct is not None, c.stdout[-300:])
            daemon = pids.get("daemon", "")
            check("cgroup finds the reparented daemon", f"\n{daemon} " in f"\n{c.stdout}",
                  f"daemon={daemon}\n{c.stdout[-500:]}")
            check("cgroup RSS nonzero", ct["rss"] not in ("NA", "0"), f"rss={ct['rss']}")
        finally:
            subprocess.run(["systemctl", "--user", "stop", unit],
                           capture_output=True, timeout=30)
            try:
                proc.wait(timeout=30)
            except subprocess.TimeoutExpired:
                proc.kill()
            daemon = pids.get("daemon")
            if daemon:
                try:
                    state = Path(f"/proc/{daemon}/stat").read_text().rsplit(")", 1)[1].split()[0]
                except FileNotFoundError:
                    state = "gone"
                check("scope stop retires reparented daemon", state in ("gone", "Z", "X", "x"), state)
            shutil.rmtree(tmp, ignore_errors=True)

    # error = unknown, never zero
    bad = run(PROCTREE, "--cgroup", "/nonexistent-cgroup-path")
    check("bad cgroup exits 2", bad.returncode == 2, bad.stderr[-200:])
    missing = run(PROCTREE, "99999999")
    check("missing pid skipped, exit 0", missing.returncode == 0, missing.stderr[-200:])
    check("missing pid TOTAL zeros", total_of(missing.stdout)["procs"] == 0, missing.stdout[-200:])

    # Denied memory reads stay unknown, distinct from genuine zero.
    import importlib.util
    from unittest.mock import patch
    spec = importlib.util.spec_from_file_location("memory", PROCTREE)
    memory = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(memory)
    with patch("builtins.open", side_effect=PermissionError("fixture denied")):
        check("denied RSS is unknown", memory.rss_of("1") is None)
        check("denied PSS is unknown", memory.pss_of("1") is None)

    # Run the real cleanup function with an injected systemctl failure and
    # real owned sleepers. The remaining cleanup must still signal every child.
    cleanup = Path(REPO, "compare.sh").read_text().split("cleanup_processes() {", 1)[1].split("\non_exit()", 1)[0]
    sleepers = [subprocess.Popen(["sleep", "30"]) for _ in range(3)]
    try:
        script = 'REPO="$1"\n'
        source = Path(REPO, "compare.sh").read_text()
        for name in ("process_identity", "stop_owned"):
            script += name + "() {" + source.split(name + "() {", 1)[1].split("\n}", 1)[0] + "\n}\n"
        script += "cleanup_processes() {" + cleanup + "\n"
        script += "on_bus() { return 1; }; log() { printf '%s\\n' \"$*\"; }\n"
        script += f"SCOPE_UNIT=fixture; SDRUN_PID={sleepers[0].pid}; XPROBE_PID={sleepers[1].pid}; XVNC_PID={sleepers[2].pid}\n"
        script += 'SDRUN_IDENTITY=$(process_identity "$SDRUN_PID"); XPROBE_IDENTITY=$(process_identity "$XPROBE_PID"); XVNC_IDENTITY=$(process_identity "$XVNC_PID")\n'
        script += "cleanup_processes"
        stopped = subprocess.run(["bash", "-c", script, "cleanup-fixture", str(Path(REPO).parent)], capture_output=True, text=True, timeout=10)
        check("scope-stop failure rejects cleanup", stopped.returncode != 0, stopped.stderr)
        for child in sleepers:
            try:
                child.wait(timeout=2)
            except subprocess.TimeoutExpired:
                check("scope-stop failure still stops owned helpers", False)
        check("scope-stop failure still stops owned helpers", True)
    finally:
        for child in sleepers:
            if child.poll() is None:
                child.kill()
            child.wait()

    # Existing profile file modification must be caught even when its parent
    # directory timestamp is unchanged. These are synthetic filesystem fixtures.
    spec = __import__('importlib.util', fromlist=['util']).spec_from_file_location(
        "guard", os.path.join(REPO, "profile_guard.py"))
    guard = __import__('importlib.util', fromlist=['util']).module_from_spec(spec)
    spec.loader.exec_module(guard)
    from unittest.mock import patch
    with tempfile.TemporaryDirectory() as directory:
        base = Path(directory)
        real = base / "config"
        profile = real / "ente"
        profile.mkdir(parents=True)
        state = profile / "state.json"
        state.write_text("old")
        upper = real / "Ente-Rune"
        upper.mkdir()
        (upper / "state.json").write_text("old")
        target = base / "target"
        target.mkdir()
        # Unrelated paths whose names merely contain "ente" are not profiles:
        # their symlinks must not reject inspection and their changes must not
        # count as profile changes.
        unrelated = real / "quickshell" / "shell"
        unrelated.mkdir(parents=True)
        (unrelated / "Center.qml").symlink_to(target, target_is_directory=True)
        timers = real / "systemd" / "user" / "timers.target.wants"
        timers.mkdir(parents=True)
        (timers / "ente-wt-gc.timer").symlink_to(target)
        content = real / "wine-mono" / "content.txt"
        content.parent.mkdir(parents=True)
        content.write_text("old")
        performance = real / "ente-performance"
        performance.mkdir()
        (performance / "state.json").write_text("old")
        # Only direct children of a base are profile roots.
        nested = real / "nested" / "ente"
        nested.mkdir(parents=True)
        (nested / "state.json").write_text("old")
        marker = base / "marker"
        marker.touch()
        # Future marker makes an untouched fixture deterministic without sleeps.
        boundary = time.time_ns() + 10_000_000_000
        os.utime(marker, ns=(boundary, boundary))
        isolated = base / "isolated"
        isolated.mkdir()
        written = isolated / "profile"
        written.touch()
        os.utime(written, ns=(boundary + 1, boundary + 1))
        roots = guard.snapshot([real])
        check("only allowlisted direct children are profile roots",
              set(roots) == {str(profile), str(upper)}, repr(roots))
        try:
            guard.check(marker, [isolated], [real, base / "missing"])
        except ValueError as error:
            check("unrelated *ente*-named symlinks accepted", False, str(error))
        else:
            check("unrelated *ente*-named symlinks accepted", True)
        os.utime(content, ns=(boundary + 1, boundary + 1))
        os.utime(performance / "state.json", ns=(boundary + 1, boundary + 1))
        os.utime(nested / "state.json", ns=(boundary + 1, boundary + 1))
        try:
            guard.check(marker, [isolated], [real, base / "missing"])
        except ValueError as error:
            check("unrelated changes during the run accepted", False, str(error))
        else:
            check("unrelated changes during the run accepted", True)
        parent_time = profile.stat().st_mtime_ns
        os.utime(state, ns=(boundary + 1, boundary + 1))
        try:
            guard.check(marker, [isolated], [real])
        except ValueError as error:
            check("modified descendant rejected with unchanged parent",
                  "changed during the run" in str(error) and profile.stat().st_mtime_ns == parent_time)
        else:
            check("modified descendant rejected", False)
        os.utime(state, ns=(boundary - 1, boundary - 1))
        try:
            guard.check(marker, [isolated], [real], [str(profile), str(upper)])
        except ValueError as error:
            check("untouched roots accepted before new-root case", False, str(error))
        else:
            check("untouched roots accepted before new-root case", True)
        new_root = real / "ente-desktop"
        new_root.mkdir()
        os.utime(new_root, ns=(boundary + 1, boundary + 1))
        try:
            guard.check(marker, [isolated], [real], [str(profile), str(upper)])
        except ValueError as error:
            check("new allowlisted root during the run rejected", "changed during the run" in str(error))
        else:
            check("new allowlisted root during the run rejected", False)
        shutil.rmtree(new_root)
        # Inject denied nested metadata even under DAC override. Directory
        # enumeration can succeed while strict child metadata still fails.
        blocked = profile / "blocked"
        (blocked / "nested").mkdir(parents=True)
        (blocked / "nested" / "state.json").write_text("old")
        original_lstat = Path.lstat
        def denied_nested(path, *args, **kwargs):
            if path == blocked / "nested":
                raise PermissionError("fixture denied nested metadata")
            return original_lstat(path, *args, **kwargs)
        with patch.object(Path, "lstat", denied_nested):
            try:
                guard.check(marker, [isolated], [real])
            except PermissionError:
                check("unsearchable ancestor fails inspection", True)
            else:
                check("unsearchable ancestor fails inspection", False)
        with patch.object(guard.os, "scandir", side_effect=PermissionError("fixture denied")):
            try:
                guard.check(marker, [written], [real])
            except PermissionError:
                check("incomplete inspection fails closed", True)
            else:
                check("incomplete inspection fails closed", False)
        baseline_file = base / "baseline.json"
        baseline_file.write_text("[]")
        failed = run(os.path.join(REPO, "profile_guard.py"), "--baseline", str(baseline_file), str(marker),
                     str(written), "--", str(state / "not-a-directory"))
        check("inspection I/O error exits nonzero", failed.returncode != 0, failed.stderr)

        # Actual CLI baseline/check round trip: deleting an existing root
        # must fail, while a base absent before launch remains acceptable.
        captured = run(os.path.join(REPO, "profile_guard.py"), "--snapshot",
                       str(baseline_file), str(real), str(base / "absent"))
        check("profile baseline captured", captured.returncode == 0, captured.stderr)
        intact = run(os.path.join(REPO, "profile_guard.py"), "--baseline",
                     str(baseline_file), str(marker), str(written), "--",
                     str(real), str(base / "absent"))
        check("untouched baseline and absent base accepted", intact.returncode == 0, intact.stderr)
        shutil.rmtree(profile)
        deleted = run(os.path.join(REPO, "profile_guard.py"), "--baseline",
                      str(baseline_file), str(marker), str(written), "--",
                      str(real), str(base / "absent"))
        check("removed profile root rejected", deleted.returncode != 0
              and "removed or renamed" in deleted.stderr, deleted.stderr)

    # XErrorEvent layout matches native Xlib: type@0 display@8
    # resourceid@16 serial@24 error_code@32 request_code@33 minor_code@34.
    lib = ctypes.CDLL("libX11.so.6")
    check("libX11 loads", bool(lib))
    import importlib.util
    spec = importlib.util.spec_from_file_location("xprobe_mod", XPROBE)
    xm = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(xm)
    off = {f: getattr(xm.XErrorEvent, f).offset for f, _ in xm.XErrorEvent._fields_}
    check("XErrorEvent native offsets",
          off == {"type": 0, "display": 8, "resourceid": 16, "serial": 24,
                  "error_code": 32, "request_code": 33, "minor_code": 34},
          repr(off))

    # xprobe
    nodel = run(XPROBE, display="")
    check("xprobe without display exits 2", nodel.returncode == 2, nodel.stderr[-200:])
    if shutil.which("Xvnc") is None:
        print("SKIP: xprobe window tests (no Xvnc)")
        print("all fixture tests passed")
        return 0
    disp = None
    for n in range(90, 120):
        if not os.path.exists(f"/tmp/.X{n}-lock"):
            disp = n
            break
    check("free display found", disp is not None)
    tmp = tempfile.mkdtemp(prefix="bench-test-")
    xvnc = subprocess.Popen(
        ["Xvnc", f":{disp}", "-nolisten", "tcp", "-geometry", "400x300", "-depth", "24",
         "-rfbport", "-1", "-rfbunixpath", os.path.join(tmp, "v.sock"),
         "-SecurityTypes", "None"],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    try:
        deadline = time.time() + 10
        while time.time() < deadline:
            if run(XPROBE, display=f":{disp}").returncode == 0:
                break
            time.sleep(0.2)
        one = run(XPROBE, display=f":{disp}")
        check("empty display exit 0, no windows", one.returncode == 0 and one.stdout == "", repr(one.stdout))
        lib.XOpenDisplay.restype = ctypes.c_void_p
        lib.XOpenDisplay.argtypes = [ctypes.c_char_p]
        d = lib.XOpenDisplay(f":{disp}".encode())
        check("test mapper opened display", bool(d))
        try:
            lib.XDefaultRootWindow.restype = ctypes.c_ulong
            lib.XDefaultRootWindow.argtypes = [ctypes.c_void_p]
            root = lib.XDefaultRootWindow(d)
            lib.XCreateSimpleWindow.restype = ctypes.c_ulong
            lib.XCreateSimpleWindow.argtypes = [ctypes.c_void_p, ctypes.c_ulong,
                                                ctypes.c_int, ctypes.c_int,
                                                ctypes.c_uint, ctypes.c_uint,
                                                ctypes.c_uint, ctypes.c_ulong, ctypes.c_ulong]
            lib.XStoreName.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_char_p]
            lib.XMapWindow.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
            lib.XFlush.argtypes = [ctypes.c_void_p]
            lib.XCloseDisplay.argtypes = [ctypes.c_void_p]
            lib.XCloseDisplay.restype = ctypes.c_int
            w = lib.XCreateSimpleWindow(d, root, 0, 0, 200, 100, 0, 0, 0)
            lib.XStoreName(d, w, b"bench-fixture-window")
            lib.XMapWindow(d, w)
            lib.XFlush(d)
            got = None
            deadline = time.time() + 10
            while time.time() < deadline:
                got = run(XPROBE, display=f":{disp}")
                if got.returncode == 0 and "bench-fixture-window" in got.stdout:
                    break
                time.sleep(0.1)
            check("one-shot lists the mapped window",
                  got.returncode == 0 and "bench-fixture-window" in got.stdout, repr(got.stdout))
            waited = run(XPROBE, "--wait", "5", display=f":{disp}")
            check("wait finds the mapped window",
                  waited.returncode == 0 and "bench-fixture-window" in waited.stdout,
                  repr(waited.stdout))
            stamped = run(XPROBE, "--ready", os.path.join(tmp, "probe-ready"), "--timestamp", "--wait", "5", display=f":{disp}")
            check("probe announces connection readiness", Path(tmp, "probe-ready").read_text() == "ready\n")
            stamp, _, window = stamped.stdout.partition(" ")
            check("probe retains detection timestamp", stamp.isdigit() and "bench-fixture-window" in window)
            check("xid matches", got.stdout.split()[0] == waited.stdout.split()[0],
                  f"{got.stdout!r} vs {waited.stdout!r}")
        finally:
            lib.XCloseDisplay(d)
    finally:
        xvnc.send_signal(signal.SIGTERM)
        try:
            xvnc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            xvnc.kill()
        shutil.rmtree(tmp, ignore_errors=True)
    print("all fixture tests passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
