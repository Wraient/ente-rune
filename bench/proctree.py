#!/usr/bin/env python3
"""Snapshot RSS/PSS of a process tree: `proctree.py [--cgroup PATH] PID...`.

Prints one line per live process, `<pid> <rss_kib|NA> <pss_kib|NA>
<cmd>`, then `TOTAL <rss_kib|NA> <pss_kib|NA> <procs>`. RSS is VmRSS
from /proc/PID/status; PSS is summed from /proc/PID/smaps_rollup.

CPU is deliberately NOT measured here: the benchmark's only CPU source
is the systemd scope's `cpu.stat` lifetime counter, which retains
exited descendants by construction. Per-snapshot CPU summation cannot
do that (reaped, reparented, or between-sample children vanish), so it
was deleted rather than fixed.

PID membership: with --cgroup, PIDs come from <PATH>/cgroup.procs, so
reparented/daemonised descendants are still counted (they cannot leave
the cgroup). Without --cgroup, descendants are found by walking PPID
links from the roots, which misses children reparented after the root
exited — prefer --cgroup for benchmark accounting.

Error = unknown, never zero: an unreadable status/smaps_rollup prints
NA for that field (a genuine zero prints 0; zombies in state Z/X/x
hold no memory, so their 0 is genuine), the TOTAL line prints NA for
any column with an unavailable sample, and the exit status is 2. The
runner must reject NA samples, not record them as 0.0 MiB. Confirmed missing
processes (raced exits) are skipped; other stat errors reject cgroup samples. Exit 0 on success.
"""

import argparse
import os
import sys


def stat_of(pid: str, *, strict=False):
    try:
        with open(f"/proc/{pid}/stat", "rb") as f:
            raw = f.read()
    except FileNotFoundError:
        return None
    except OSError:
        if strict:
            raise
        return None
    try:
        head, tail = raw.rsplit(b")", 1)
        comm = head.split(b"(", 1)[1].decode("utf-8", "replace")
        fields = tail.split()
        state = fields[0].decode()
        ppid = int(fields[1])
    except (IndexError, ValueError):
        if strict:
            raise ValueError("malformed process stat") from None
        return None
    return state, ppid, comm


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




def pids_in_cgroup(path: str):
    try:
        with open(os.path.join(path, "cgroup.procs"), "rb") as f:
            return [p.decode().strip() for p in f.read().split() if p.strip().isdigit()]
    except OSError:
        return None


def descendants(roots: set) -> set:
    table: dict[str, tuple[str, int, str]] = {}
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
        for pid, (_state, ppid, _comm) in table.items():
            if pid not in keep and str(ppid) in keep:
                keep.add(pid)
                changed = True
    return keep


def fmt(v) -> str:
    return str(v) if v is not None else "NA"


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--cgroup", default=None)
    ap.add_argument("roots", nargs="*")
    args = ap.parse_args()

    if args.cgroup and not os.path.isfile(os.path.join(args.cgroup, "cgroup.procs")):
        print(f"proctree: no cgroup.procs under {args.cgroup}", file=sys.stderr)
        return 2

    if args.cgroup:
        members = pids_in_cgroup(args.cgroup)
        if members is None:
            return 2
        members = set(members)
    else:
        members = descendants({p for p in args.roots if p.isdigit()})

    total_rss = total_pss = 0
    n = 0
    complete = True
    for pid in sorted(members, key=int):
        try:
            st = stat_of(pid, strict=bool(args.cgroup))
        except (OSError, ValueError):
            complete = False
            continue
        if st is None:
            continue
        state, _ppid, comm = st
        if state in ("Z", "X", "x"):
            # Zombies hold no memory: genuine 0, not a failed read.
            rss, pss = 0, 0
        else:
            rss = rss_of(pid)
            pss = pss_of(pid)
        if rss is None or pss is None:
            complete = False
        total_rss += rss or 0
        total_pss += pss or 0
        n += 1
        print(f"{pid} {fmt(rss)} {fmt(pss)} [{comm}]")
    if not complete:
        print("TOTAL NA NA 0")
        return 2
    print(f"TOTAL {total_rss} {total_pss} {n}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
