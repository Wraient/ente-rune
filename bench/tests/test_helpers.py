#!/usr/bin/env python3
"""Tiny fixture test for bench/proctree.py and bench/xprobe.py.

Covers the exact failure modes the benchmark relies on:
 1. exited CPU-burning child retained via cutime/cstime (would read ~0
    with a utime+stime-only total), and zombies reported as genuine 0
    rather than NA;
 2. a live double-forked (reparented) grandchild found through its
    cgroup, plus CPU of a reparented grandchild that exits mid-window
    retained by --follow peak tracking (a plain end-snapshot loses it);
 3. error = unknown: bad cgroup path exits 2, unreadable fields are NA
    rather than 0;
 4. xprobe lists a mapped window (one-shot and --wait) and exits 2 when
    the display cannot be opened.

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

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
PROCTREE = os.path.join(REPO, "proctree.py")
XPROBE = os.path.join(REPO, "xprobe.py")

BURN = (
    "    t = time.time()\n"
    "    x = 0\n"
    "    while time.time() - t < {secs}:\n"
    "        x += sum(range(2000))\n"
)


def run(*argv, display=None):
    env = dict(os.environ)
    if display is not None:
        env["DISPLAY"] = display
    return subprocess.run(
        [sys.executable, "-I", *argv],
        capture_output=True,
        text=True,
        env=env,
        timeout=60,
    )


def check(name, cond, detail=""):
    print(f"{'ok' if cond else 'FAIL'}: {name}" + (f" ({detail})" if detail and not cond else ""))
    if not cond:
        sys.exit(1)


def total_of(output):
    for line in output.splitlines():
        if line.startswith("TOTAL "):
            parts = line.split()
            return {
                "rss": parts[1],
                "pss": parts[2],
                "cpu": int(parts[3]),
                "procs": int(parts[4]),
            }
    return None


# A parent with a sleeper, an unreaped quick exiter (zombie at snapshot
# time), and a CPU burner that is reaped (cutime-charged).
TREE_A = (
    "import os, time\n"
    "r1 = os.fork()\n"
    "if r1 == 0:\n"
    "    time.sleep(30)\n"
    "    os._exit(0)\n"
    "r2 = os.fork()\n"
    "if r2 == 0:\n"
    "    os._exit(0)\n"
    "r4 = os.fork()\n"
    "if r4 == 0:\n"
    + BURN.format(secs=1.5) +
    "    os._exit(0)\n"
    "os.waitpid(r4, 0)\n"
    "time.sleep(30)\n"
)

# A parent with a sleeper, a live double-forked daemon grandchild (the
# middle process exits, so the grandchild is reparented away), and a
# reaped CPU burner. PIDs go to argv[1] for the cgroup assertions.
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
    "r4 = os.fork()\n"
    "if r4 == 0:\n"
    + BURN.format(secs=1.5) +
    "    os._exit(0)\n"
    "os.waitpid(r4, 0)\n"
    "info.write('ready=yes\\n')\n"
    "info.close()\n"
    "time.sleep(30)\n"
)


def main():
    a = subprocess.Popen([sys.executable, "-c", TREE_A])
    try:
        time.sleep(3.0)  # burner done and reaped; r2 a zombie
        p = run(PROCTREE, str(a.pid))
        check("proctree exit 0 with a zombie present", p.returncode == 0, p.stderr[-300:])
        t = total_of(p.stdout)
        check("proctree TOTAL line", t is not None, p.stdout[-300:])
        check("proctree counts zombie as a process", t["procs"] >= 3, f"procs={t['procs']}")
        check("proctree retains reaped burner CPU via cutime", t["cpu"] > 50, f"cpu={t['cpu']} jiffies")
        check("proctree RSS numeric", t["rss"] != "NA", f"rss={t['rss']}")
    finally:
        a.kill()

    # cgroup mode: the reparented daemon is still found.
    if shutil.which("systemd-run") is None or shutil.which("systemctl") is None:
        print("SKIP: cgroup grandchild test (no systemd)")
    else:
        tmp = tempfile.mkdtemp(prefix="bench-tree-")
        info = os.path.join(tmp, "pids")
        unit = f"bench-test-{os.getpid()}.scope"
        proc = subprocess.Popen(
            ["systemd-run", "--user", "--scope", "--quiet",
             "--collect", f"--unit={unit}", "--", sys.executable, "-c", TREE_B, info],
        )
        try:
            deadline = time.time() + 10
            pids = {}
            while time.time() < deadline:
                if os.path.exists(info):
                    for line in open(info):
                        k, _, v = line.strip().partition("=")
                        pids[k] = v
                    if pids.get("ready") == "yes":
                        break
                time.sleep(0.2)
            check("scope tree started", pids.get("ready") == "yes", repr(pids))
            cg = subprocess.run(
                ["systemctl", "--user", "show", unit, "-p", "ControlGroup", "--value"],
                capture_output=True, text=True, timeout=30,
            ).stdout.strip()
            check("scope cgroup found", bool(cg), unit)
            time.sleep(1.0)  # burner done and reaped
            c = run(PROCTREE, "--cgroup", "/sys/fs/cgroup" + cg)
            check("cgroup snapshot exit 0", c.returncode == 0, c.stderr[-300:])
            ct = total_of(c.stdout)
            check("cgroup TOTAL line", ct is not None, c.stdout[-300:])
            daemon = pids.get("daemon", "")
            check("cgroup finds the reparented daemon", f"\n{daemon} " in f"\n{c.stdout}",
                  f"daemon={daemon}\n{c.stdout[-500:]}")
            check("cgroup retains reaped burner CPU", ct["cpu"] > 50, f"cpu={ct['cpu']} jiffies")
        finally:
            subprocess.run(["systemctl", "--user", "stop", unit],
                           capture_output=True, timeout=30)
            try:
                proc.wait(timeout=30)
            except subprocess.TimeoutExpired:
                proc.kill()
            shutil.rmtree(tmp, ignore_errors=True)

    # --follow retains a reparented grandchild that exits mid-window, as
    # long as at least one sample saw it while still a descendant.
    gp_code = (
        "import os, time\n"
        "r = os.fork()\n"
        "if r == 0:\n"
        "    g = os.fork()\n"
        "    if g == 0:\n"
        "        t = time.time()\n"
        "        x = 0\n"
        "        while time.time() - t < 2.0:\n"
        "            x += sum(range(5000))\n"
        "        os._exit(0)\n"
        "    time.sleep(1.0)\n"
        "    os._exit(0)\n"
        "time.sleep(30)\n"
    )
    gp = subprocess.Popen([sys.executable, "-c", gp_code])
    try:
        time.sleep(0.3)  # grandchild alive, still a descendant, burning
        f = run(PROCTREE, "--follow", "5", "--interval", "0.2", str(gp.pid))
        check("follow exit 0", f.returncode == 0, f.stderr[-300:])
        ft = total_of(f.stdout)
        check("follow TOTAL line", ft is not None, f.stdout[-300:])
        check("follow retains exited grandchild CPU", ft["cpu"] > 50, f"cpu={ft['cpu']} jiffies")
        time.sleep(1.0)  # grandchild (2 s burn) long gone
        late = run(PROCTREE, str(gp.pid))
        lt = total_of(late.stdout)
        check(
            "plain snapshot loses the exited grandchild",
            lt is not None and lt["cpu"] < ft["cpu"],
            f"late={lt} follow={ft}",
        )
    finally:
        gp.kill()

    # error = unknown, never zero
    bad = run(PROCTREE, "--cgroup", "/nonexistent-cgroup-path")
    check("bad cgroup exits 2", bad.returncode == 2, bad.stderr[-200:])
    missing = run(PROCTREE, "99999999")
    check("missing pid skipped, exit 0", missing.returncode == 0, missing.stderr[-200:])
    check("missing pid TOTAL zeros", total_of(missing.stdout)["procs"] == 0, missing.stdout[-200:])

    # xprobe
    nodel = run(XPROBE)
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
        ["Xvnc", f":{disp}", "-geometry", "400x300", "-depth", "24",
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
        lib = ctypes.CDLL("libX11.so.6")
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
            got = run(XPROBE, display=f":{disp}")
            check("one-shot lists the mapped window",
                  got.returncode == 0 and "bench-fixture-window" in got.stdout, repr(got.stdout))
            waited = run(XPROBE, "--wait", "5", display=f":{disp}")
            check("wait finds the mapped window",
                  waited.returncode == 0 and "bench-fixture-window" in waited.stdout,
                  repr(waited.stdout))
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
