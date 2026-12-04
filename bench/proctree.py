#!/usr/bin/env python3
"""Snapshot RSS/PSS/CPU of a process tree.

Usage:
  proctree.py [--cgroup PATH] PID...
  proctree.py --follow SECS [--interval S] [--cgroup PATH] PID...

Prints one line per live process, `<pid> <rss_kib|NA> <pss_kib|NA>
<jiffies> <cmd>`, then `TOTAL <rss_kib|NA> <pss_kib|NA> <jiffies>
<procs>`. RSS is VmRSS from /proc/PID/status; PSS is summed from
/proc/PID/smaps_rollup; jiffies are utime+stime+cutime+cstime from
/proc/PID/stat, i.e. USER_HZ ticks of CPU consumed by the whole tree.
cutime/cstime are the calling process's *reaped* children's CPU, so a
child that already exited and was waited for is still counted once; a live child is counted through
its own utime/stime, never double. Zombies (state Z/X/x) hold no memory,
so their 0 is genuine, reported numerically; any other unreadable field
is NA (see below).

PID membership: with --cgroup, PIDs come from <PATH>/cgroup.procs, so
reparented/daemonised descendants are still counted (they cannot leave
the cgroup). Without --cgroup, descendants are found by walking PPID
links from the roots, which misses children reparented after the root
exited -- prefer --cgroup for benchmark accounting.

Error = unknown, never zero: an unreadable status/smaps_rollup prints
NA for that field (a genuine zero prints 0), the TOTAL line prints NA
for any column with an unavailable sample, and the exit status is 2.
The runner must reject NA samples, not record them as 0.0 MiB.

--follow SECS re-samples every --interval seconds (default 1.0) and
prints the last snapshot in the same format, except the TOTAL CPU is
the sum over PIDs of each PID's *maximum* observed jiffies, so CPU of
processes that started and exited between the first and last sample is
retained. RSS/PSS/procs come from the last sample. Missing processes
(raced exits, other users) are skipped. Exit 0 on success, 2 when any
sample was incomplete.
"""

import argparse
import os
import sys
import time


def stat_of(pid: str):
    try:
        with open(f"/proc/{pid}/stat", "rb") as f:
            raw = f.read()
    except OSError:
        return None
    try:
        head, tail = raw.rsplit(b")", 1)
        comm = head.split(b"(", 1)[1].decode("utf-8", "replace")
        fields = tail.split()
        state = fields[0].decode()
        ppid = int(fields[1])
        utime = int(fields[11])
        stime = int(fields[12])
        cutime = int(fields[13])
        cstime = int(fields[14])
    except (IndexError, ValueError):
        return None
    return state, ppid, utime + stime + cutime + cstime, comm


def mem_field(pid: str, path: str, key: bytes):
    """KiB value of key in a /proc status-like file, or None when unknown."""
    try:
        with open(f"/proc/{pid}/{path}", "rb") as f:
            for line in f:
                if line.startswith(key):
                    return int(line.split()[1])
    except OSError:
        return None
    return None


def rss_of(pid: str):
    return mem_field(pid, "status", b"VmRSS:")


def pss_of(pid: str):
    return mem_field(pid, "smaps_rollup", b"Pss:")


def cmd_of(pid: str, comm: str) -> str:
    try:
        with open(f"/proc/{pid}/cmdline", "rb") as f:
            args = [a.decode("utf-8", "replace") for a in f.read().split(b"\0") if a]
        if args:
            return " ".join(args)[:160]
    except OSError:
        pass
    return f"[{comm}]"


def pids_in_cgroup(path: str):
    try:
        with open(os.path.join(path, "cgroup.procs"), "rb") as f:
            return [p.decode().strip() for p in f.read().split() if p.strip().isdigit()]
    except OSError:
        return None


def descendants(roots: set) -> set:
    table: dict[str, tuple[str, int, int, str]] = {}
    for pid in os.listdir("/proc"):
        if not pid.isdigit():
            continue
        st = stat_of(pid)
        if st is None:
            continue
        table[pid] = st
    keep = set(roots)
    changed = True
    while changed:
        changed = False
        for pid, (_state, ppid, _cpu, _comm) in table.items():
            if pid not in keep and str(ppid) in keep:
                keep.add(pid)
                changed = True
    return keep


def snapshot(member_pids) -> tuple[list, int | None, int | None, int, int, bool]:
    """One snapshot. Returns (rows, rss, pss, cpu, n, complete).

    Zombies (state Z/X/x) hold no memory: their 0 is genuine, not a
    failed read. Any other unreadable field is NA and fails the sample.
    """
    rows = []
    total_rss = total_pss = total_cpu = 0
    n = 0
    complete = True
    for pid in sorted(member_pids, key=int):
        st = stat_of(pid)
        if st is None:
            continue
        state, _ppid, cpu, comm = st
        if state in ("Z", "X", "x"):
            rss, pss = 0, 0
        else:
            rss = rss_of(pid)
            pss = pss_of(pid)
        if rss is None or pss is None:
            complete = False
        total_rss += rss or 0
        total_pss += pss or 0
        total_cpu += cpu
        n += 1
        rows.append(
            f"{pid} {rss if rss is not None else 'NA'} "
            f"{pss if pss is not None else 'NA'} {cpu} {cmd_of(pid, comm)}"
        )
    if not complete:
        return rows, None, None, total_cpu, n, False
    return rows, total_rss, total_pss, total_cpu, n, True


def fmt(v) -> str:
    return str(v) if v is not None else "NA"


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--cgroup", default=None)
    ap.add_argument("--follow", type=float, default=0.0)
    ap.add_argument("--interval", type=float, default=1.0)
    ap.add_argument("roots", nargs="*")
    args = ap.parse_args()

    if args.cgroup and not os.path.isfile(os.path.join(args.cgroup, "cgroup.procs")):
        print(f"proctree: no cgroup.procs under {args.cgroup}", file=sys.stderr)
        return 2

    def members():
        if args.cgroup:
            pids = pids_in_cgroup(args.cgroup)
            if pids is None:
                return None
            return set(pids)
        return descendants({p for p in args.roots if p.isdigit()})

    if args.follow > 0:
        peak: dict[str, int] = {}
        last = ([], None, None, 0, 0, True)
        deadline = time.monotonic() + args.follow
        any_incomplete = False
        while True:
            m = members()
            if m is None:
                return 2
            rows, rss, pss, _cpu, n, complete = snapshot(m)
            if not complete:
                any_incomplete = True
            for row in rows:
                pid, _r, _p, cpu, _c = row.split(None, 4)
                cpu = int(cpu)
                if cpu > peak.get(pid, -1):
                    peak[pid] = cpu
            last = (rows, rss, pss, 0, n, complete)
            if time.monotonic() >= deadline:
                break
            time.sleep(min(args.interval, max(0.05, deadline - time.monotonic())))
        rows, rss, pss, _cpu, n, _complete = last
        for row in rows:
            print(row)
        print(f"TOTAL {fmt(rss)} {fmt(pss)} {sum(peak.values())} {n}")
        return 2 if any_incomplete else 0

    m = members()
    if m is None:
        return 2
    rows, rss, pss, cpu, n, complete = snapshot(m)
    for row in rows:
        print(row)
    print(f"TOTAL {fmt(rss)} {fmt(pss)} {cpu} {n}")
    return 0 if complete else 2


if __name__ == "__main__":
    sys.exit(main())
