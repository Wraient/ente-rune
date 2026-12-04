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
    # self = this process's own CPU; kids = already-reaped children's CPU.
    # The TOTAL line prints self+kids per process (unchanged format); follow
    # mode keeps them separate so reaped CPU is counted exactly once.
    return state, ppid, utime + stime, cutime + cstime, comm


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
    table: dict[str, tuple[str, int, int, int, str]] = {}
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
        for pid, (_state, ppid, _self, _kids, _comm) in table.items():
            if pid not in keep and str(ppid) in keep:
                keep.add(pid)
                changed = True
    return keep


def snapshot(member_pids) -> tuple[list, int | None, int | None, int, int, int, bool]:
    """One snapshot. Returns (rows, rss, pss, self_cpu, kids_cpu, n, complete).

    Zombies (state Z/X/x) hold no memory: their 0 is genuine, not a
    failed read. Any other unreadable field is NA and fails the sample.
    """
    rows = []
    total_rss = total_pss = total_self = total_kids = 0
    n = 0
    complete = True
    for pid in sorted(member_pids, key=int):
        st = stat_of(pid)
        if st is None:
            continue
        state, _ppid, self_cpu, kids_cpu, comm = st
        if state in ("Z", "X", "x"):
            rss, pss = 0, 0
        else:
            rss = rss_of(pid)
            pss = pss_of(pid)
        if rss is None or pss is None:
            complete = False
        total_rss += rss or 0
        total_pss += pss or 0
        total_self += self_cpu
        total_kids += kids_cpu
        n += 1
        rows.append(
            f"{pid} {rss if rss is not None else 'NA'} "
            f"{pss if pss is not None else 'NA'} {self_cpu + kids_cpu} {cmd_of(pid, comm)}"
        )
    if not complete:
        return rows, None, None, total_self, total_kids, n, False
    return rows, total_rss, total_pss, total_self, total_kids, n, True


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
        # Lifetime CPU without double counting. Per-PID peaks of *own* CPU
        # are kept, plus each live PID's final reaped-children CPU. A
        # disappeared PID's peak is dropped only when its reaping chain
        # reaches a still-live member whose final kids total actually
        # contains it (kids_end >= peak): that is the wait() evidence that
        # the CPU arrived. A reparented-then-exited child keeps its peak
        # (its last parent chain leads outside the live tree, or the live
        # end's kids never grew to cover it — e.g. a zombie middle that
        # exited without reaping). Kept peaks hold own CPU only; a kept
        # PID's own reaped children are kept as separate peaks, so nothing
        # is lost and nothing is counted twice.
        # Residual gaps (fallback mode only; cgroup cpu.stat, the
        # benchmark's source of truth, has none): a child reparented AND
        # exited between two samples is still lost, and PID reuse across
        # samples can merge two processes' peaks.
        peak_self: dict[str, int] = {}
        last_info: dict[str, tuple[str, bool]] = {}
        kids_end: dict[str, int] = {}
        live: set[str] = set()
        last = ([], None, None, 0, 0, 0, True)
        deadline = time.monotonic() + args.follow
        any_incomplete = False
        while True:
            m = members()
            if m is None:
                return 2
            rows, rss, pss, _self, _kids, n, complete = snapshot(m)
            if not complete:
                any_incomplete = True
            cur: dict[str, tuple[str, str, int]] = {}
            for row in rows:
                pid = row.split(None, 4)[0]
                st = stat_of(pid)
                if st is None:
                    continue
                state, _ppid, self_cpu, _kids_cpu, _comm = st
                cur[pid] = (state, str(_ppid), self_cpu)
            for pid, (_state, ppid, self_cpu) in cur.items():
                if self_cpu > peak_self.get(pid, -1):
                    peak_self[pid] = self_cpu
                parent = cur.get(ppid)
                last_info[pid] = (
                    ppid,
                    parent is not None and parent[0] not in ("Z", "X", "x"),
                )
            last = (rows, rss, pss, 0, 0, n, complete)
            if time.monotonic() >= deadline:
                break
            time.sleep(min(args.interval, max(0.05, deadline - time.monotonic())))

        def absorbed(pid: str) -> bool:
            peak = peak_self.get(pid, 0)
            seen = set()
            p = pid
            while True:
                info = last_info.get(p)
                if info is None:
                    return False
                parent, ok = info
                if not ok:
                    return False
                if parent in seen:
                    return False
                seen.add(parent)
                if parent in live:
                    return kids_end.get(parent, 0) >= peak
                p = parent

        rows, rss, pss, _self, _kids, n, _complete = last
        live = set()
        for row in rows:
            pid = row.split(None, 4)[0]
            live.add(pid)
            st = stat_of(pid)
            kids_end[pid] = st[3] if st is not None else 0
        for row in rows:
            print(row)
        total = sum(peak_self.get(pid, 0) + kids_end.get(pid, 0) for pid in live)
        total += sum(cpu for pid, cpu in peak_self.items() if pid not in live and not absorbed(pid))
        print(f"TOTAL {fmt(rss)} {fmt(pss)} {total} {n}")
        return 2 if any_incomplete else 0

    m = members()
    if m is None:
        return 2
    rows, rss, pss, self_cpu, kids_cpu, n, complete = snapshot(m)
    for row in rows:
        print(row)
    print(f"TOTAL {fmt(rss)} {fmt(pss)} {self_cpu + kids_cpu} {n}")
    return 0 if complete else 2


if __name__ == "__main__":
    sys.exit(main())
