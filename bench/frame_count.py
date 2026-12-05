#!/usr/bin/env python3
"""Count completed native Rune submission records; missing/malformed is unknown, never zero.

compare.sh bounds this app-owned trace reader externally in wall time, including
blocked reads and TERM-resistant processes. This is a time-only guarantee, not a
byte or allocation cap; the producer is Rune's own submission trace writer.
"""
import json
import math
from pathlib import Path
import sys


def count_frames(path):
    count = 0
    header = False
    with Path(path).open('rb') as stream:
        for raw in stream:
            # The writer may be appending its last record while we take a snapshot.
            if not raw.endswith(b'\n'):
                break
            record = json.loads(raw)
            if not isinstance(record, dict):
                raise ValueError('invalid record')
            if not header:
                if record.get('type') != 'header' or record.get('clock') != 'wall':
                    raise ValueError('not a native trace')
                header = True
            elif 't' in record:
                t, n = record['t'], record.get('n')
                if (type(t) not in (int, float) or not math.isfinite(t) or t < 0
                        or type(n) is not int or n < 1):
                    raise ValueError('invalid frame')
                count += n
            else:
                raise ValueError('unexpected native trace record')
    if not header:
        raise ValueError('missing native trace header')
    return count


def main():
    try:
        if len(sys.argv) != 2:
            raise ValueError('expected trace path')
        print(count_frames(sys.argv[1]))
        return 0
    except (OSError, ValueError, UnicodeError):
        print('native frame counter unavailable or invalid', file=sys.stderr)
        return 2


if __name__ == '__main__':
    sys.exit(main())
