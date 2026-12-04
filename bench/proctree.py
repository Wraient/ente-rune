#!/usr/bin/env python3
"""Snapshot RSS/PSS/CPU of a process tree: `proctree.py PID...`.

Prints one line per live process, `<pid> <rss_kib> <pss_kib> <jiffies> <cmd>`,
then `TOTAL <rss_kib> <pss_kib> <jiffies> <procs>`. RSS is VmRSS from
/proc/PID/status; PSS is summed from /proc/PID/smaps_rollup (0 when the
kernel denies it); jiffies are utime+stime from /proc/PID/stat, i.e.
USER_HZ ticks of CPU consumed by the whole tree. Missing processes
(raced exits, other users) are skipped. Exit 0 always.
"""

import os
import sys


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
        ppid = int(fields[1])
        utime = int(fields[11])
        stime = int(fields[12])
    except (IndexError, ValueError):
        return None
    return ppid, utime + stime, comm


def rss_of(pid: str) -> int:
    try:
        with open(f"/proc/{pid}/status", "rb") as f:
            for line in f:
                if line.startswith(b"VmRSS:"):
                    return int(line.split()[1])
    except OSError:
        pass
    return 0


def pss_of(pid: str) -> int:
    try:
        with open(f"/proc/{pid}/smaps_rollup", "rb") as f:
            for line in f:
                if line.startswith(b"Pss:"):
                    return int(line.split()[1])
    except OSError:
        pass
    return 0


def cmd_of(pid: str, comm: str) -> str:
    try:
        with open(f"/proc/{pid}/cmdline", "rb") as f:
            args = [a.decode("utf-8", "replace") for a in f.read().split(b"\0") if a]
        if args:
            return " ".join(args)[:160]
    except OSError:
        pass
    return f"[{comm}]"


def main() -> int:
    roots = {p for p in sys.argv[1:] if p.isdigit()}
    table: dict[str, tuple[int, int, str]] = {}
    for pid in os.listdir("/proc"):
        if not pid.isdigit():
            continue
        st = stat_of(pid)
        if st is None:
            continue
        table[pid] = st
    # Descendants of any root, roots included.
    keep = set(roots)
    changed = True
    while changed:
        changed = False
        for pid, (ppid, _cpu, _comm) in table.items():
            if pid not in keep and str(ppid) in keep:
                keep.add(pid)
                changed = True
    total_rss = total_pss = total_cpu = 0
    n = 0
    for pid in sorted(keep, key=int):
        st = table.get(pid)
        if st is None:
            continue
        _ppid, cpu, comm = st
        rss = rss_of(pid)
        pss = pss_of(pid)
        total_rss += rss
        total_pss += pss
        total_cpu += cpu
        n += 1
        print(f"{pid} {rss} {pss} {cpu} {cmd_of(pid, comm)}")
    print(f"TOTAL {total_rss} {total_pss} {total_cpu} {n}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
