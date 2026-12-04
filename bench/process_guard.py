#!/usr/bin/env python3
"""Linux process identity checks; pidfds prevent signalling a recycled PID."""
import os
from pathlib import Path
import select
import signal
import sys


def identity(pid):
    # comm may contain spaces and parentheses; fields after the final ')' begin
    # at field 3 (state), so starttime (field 22) is offset 19.
    fields = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
    if fields[0] in ("Z", "X", "x"):
        raise ProcessLookupError("process exited")
    return fields[19]


def guard(action, pid, expected):
    try:
        fd = os.pidfd_open(pid)
    except ProcessLookupError:
        return action == "stop"
    try:
        try:
            matches = bool(expected) and identity(pid) == expected
        except (FileNotFoundError, ProcessLookupError):
            matches = False
        if not matches:
            return action == "stop" and bool(expected)  # Never signal an unproven identity.
        if action == "stop":
            try:
                poller = select.poll()
                poller.register(fd, select.POLLIN)
                signal.pidfd_send_signal(fd, signal.SIGTERM)
                if not poller.poll(2000):
                    signal.pidfd_send_signal(fd, signal.SIGKILL)
                    if not poller.poll(2000):
                        return False
            except ProcessLookupError:
                pass
        return True
    finally:
        os.close(fd)


def main():
    try:
        if sys.argv[1] == "check":
            fd = os.pidfd_open(os.getpid())
            try:
                signal.pidfd_send_signal(fd, 0)
            finally:
                os.close(fd)
            return 0
        action, pid = sys.argv[1:3]
        pid = int(pid)
        if action == "identity":
            print(identity(pid))
            return 0
        return 0 if guard(action, pid, sys.argv[3]) else 1
    except (OSError, ValueError, IndexError, AttributeError):
        print("process identity probe failed (requires Python 3.9+ and Linux pidfds)", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
