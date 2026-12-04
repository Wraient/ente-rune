#!/usr/bin/env python3
"""Deterministic shell/FS fixtures. Never run compare.sh's entry point or apps."""
import importlib.util
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

BENCH = Path(__file__).resolve().parents[1]


def load(name):
    spec = importlib.util.spec_from_file_location(name, BENCH / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def function(name):
    source = (BENCH / 'compare.sh').read_text()
    return name + '() {' + source.split(name + '() {', 1)[1].split('\n}', 1)[0] + '\n}\n'


def shell(source):
    return subprocess.run(['bash', '-c', 'set -euo pipefail\n' + source],
                          text=True, capture_output=True, timeout=10)


class CompareFixtures(unittest.TestCase):
    def test_symlink_bases_and_profiles(self):
        guard = load('profile_guard')
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            target = root / 'target'
            target.mkdir()
            base = root / 'config'
            base.symlink_to(target, target_is_directory=True)
            with self.assertRaisesRegex(ValueError, 'base is a symlink'):
                guard.snapshot([base])
            base.unlink()
            base.mkdir()
            (base / 'ente').symlink_to(target, target_is_directory=True)
            with self.assertRaisesRegex(ValueError, 'profile root is a symlink'):
                guard.snapshot([base])

    def test_pid_reuse_never_signalled(self):
        guard = load('process_guard')
        with patch.object(guard.os, 'pidfd_open', return_value=42), \
             patch.object(guard.os, 'close'), \
             patch.object(guard, 'identity', return_value='new'), \
             patch.object(guard.signal, 'pidfd_send_signal') as send:
            self.assertTrue(guard.guard('stop', 123, 'old'))
            send.assert_not_called()
            self.assertFalse(guard.guard('alive', 123, 'old'))
            self.assertTrue(guard.guard('stop', 123, 'new'))
            send.assert_called_once_with(42, guard.signal.SIGTERM)

    def test_resource_refusals(self):
        funcs = function('disk_available_kib') + function('require_resources')
        for mode in ('df-fail', 'df-garbage', 'disk-low', 'mem-low', 'mem-garbage', 'ok'):
            script = funcs + r'''
log() { echo "$*" >&2; }
REPO=.
df() {
    case "$MODE" in
        df-fail) return 1;;
        df-garbage) printf 'Avail\nunknown\n';;
        disk-low) printf 'Avail\n5242879\n';;
        *) printf 'Avail\n5242880\n';;
    esac
}
awk() {
    if [[ "$*" == *'/proc/meminfo'* ]]; then
        case "$MODE" in mem-low) echo 6291455;; mem-garbage) echo bad;; *) echo 6291456;; esac
    else command awk "$@"; fi
}
require_resources
'''
            result = shell(f'MODE={mode}\n' + script)
            self.assertEqual(result.returncode == 0, mode == 'ok', (mode, result.stderr))

    def test_listener_failure_rejected(self):
        for stub, accepted in [('return 1', False), ('echo "LISTEN 0 1 0.0.0.0:5997"', False), ('echo header', True)]:
            result = shell(function('check_listeners') + f'log() {{ :; }}; D=97; ss() {{ {stub}; }}\ncheck_listeners')
            self.assertEqual(result.returncode == 0, accepted, result.stderr)

    def test_home_requires_exact_key(self):
        script = function('check_app_env') + r'''
log() { :; }
for key in HOME XDG_CONFIG_HOME XDG_DATA_HOME XDG_STATE_HOME XDG_CACHE_HOME XDG_RUNTIME_DIR DISPLAY XAUTHORITY XDG_SESSION_TYPE DBUS_SESSION_BUS_ADDRESS; do
    export "$key=value"
done
APP_ENV=$(env)
check_app_env
APP_ENV=$(printf '%s\n' "$APP_ENV" | grep -v '^HOME=')
check_app_env
'''
        self.assertNotEqual(shell(script).returncode, 0)

    def measure(self, mode):
        with tempfile.TemporaryDirectory() as directory:
            funcs = ''.join(function(n) for n in ('check_uint', 'check_app_env', 'check_listeners', 'validate_window_end', 'measure'))
            script = f'REPO={str(BENCH.parent)!r}\nWORK={directory!r}\nMODE={mode}\n' + funcs + r'''
RUNS_TSV="$WORK/rows"; : > "$RUNS_TSV"
IDLE_S=60; KEEP=0; PATH=/usr/bin:/bin; LANG=C
REAL_XDG_CONFIG_HOME=/fixture/config; REAL_XDG_DATA_HOME=/fixture/data
REAL_XDG_STATE_HOME=/fixture/state; REAL_XDG_CACHE_HOME=/fixture/cache
SCOPE_UNIT=; SDRUN_PID=; XPROBE_PID=; XVNC_PID=
trap 'cleanup_processes' EXIT
log() { echo "$*"; }
require_resources() { [ "$MODE" != resources-low ]; }
wait_for_quiet() { :; }; contention() { :; }; free_display() { echo 97; }
mkfifo "$WORK/probe-checkpoint" "$WORK/app-checkpoint"
process_identity() {
    if [ "$1" = "${XPROBE_PID:-}" ]; then read -r _ < "$WORK/probe-checkpoint"; fi
    echo 123
}
cleanup_processes() {
    local p
    for p in "$SDRUN_PID" "$XPROBE_PID" "$XVNC_PID"; do
        if [ -n "$p" ]; then command kill "$p" 2>/dev/null || true; wait "$p" 2>/dev/null || true; fi
    done
    SDRUN_PID=; XPROBE_PID=; XVNC_PID=
}
Xvnc() { exec /usr/bin/sleep 30; }
xdpyinfo() { :; }; ss() { echo header; }; import() { :; }
# Only cgroup existence is synthetic; ordinary filesystem checks stay real.
[() {
    if [[ "${1:-}" == -f && "${2:-}" == /sys/fs/cgroup/*/cgroup.procs ]]; then return 0; fi
    builtin [ "$@"
}
on_bus() {
    if [ "$1" = systemd-run ]; then
        shift
        while [ "$1" != -- ]; do shift; done
        shift
        exec "$@"
    fi
    return 0
}
# Fixture executable records exactly the environment the production launch gives it.
cat > "$WORK/app" <<'APP'
#!/bin/bash
/usr/bin/env > "$HOME/env"
echo ready > "$HOME/../app-checkpoint"
exec /usr/bin/sleep 30
APP
chmod +x "$WORK/app"
export ELECTRON_OVERRIDE_DIST_PATH=/unwanted LD_PRELOAD= RUNE_OVERRIDE=/unwanted
sleep() { :; }
kill() { builtin kill "$@"; }
cgroup_of_scope() { echo fixture; }
cgroup_procs() { printf '999999\n%s\n' "$SDRUN_PID"; }
read_app_env() {
    read -r _ < "$WORK/app-checkpoint"
    cat "$HOME/env"
}
cpu_usage_usec() { echo 1000000; }
date() {
    local n=0
    [ ! -f "$WORK/clock" ] || n=$(cat "$WORK/clock")
    echo $((n+1)) > "$WORK/clock"
    case "$n" in
        0) [ -f "$WORK/probe-ready-$label-$run" ] || return 1; echo 100000000000;;
        1) echo 105000000000;;
        *) if [ "$MODE" = late-elapsed ]; then echo 162000000000; else echo 160000000000; fi;;
    esac
}
python3() {
    case "$2" in
        */xprobe.py)
            if [[ "$*" == *--wait* ]]; then
                touch "$WORK/probe-ready-$label-$run"
                echo ready > "$WORK/probe-checkpoint"
                if [ "$MODE" = late-map ]; then echo '161000000000 42 fixture'; else echo '100100000000 42 fixture'; fi
            else
                case "$MODE" in no-windows) :;; replaced-window) echo '43 helper';; *) echo '42 fixture';; esac
            fi;;
        */process_guard.py)
            [ "$MODE" != main-died-at-20 ];;
        */proctree.py) echo 'TOTAL 1024 512 2';;
        */profile_guard.py)
            [[ "$*" == *"$REAL_XDG_STATE_HOME"* && "$*" == *"$REAL_XDG_CACHE_HOME"* ]] || return 1
            if [[ "$*" == *--baseline* ]]; then
                [ -f "$HOME/env" ] || return 1
                ! grep -E '^(LD_PRELOAD|ELECTRON_OVERRIDE_DIST_PATH|RUNE_OVERRIDE)=' "$HOME/env" || return 1
                grep -Fx 'XDG_SESSION_TYPE=x11' "$HOME/env" >/dev/null || return 1
                grep -Fx 'DBUS_SESSION_BUS_ADDRESS=disabled:' "$HOME/env" >/dev/null || return 1
            fi;;
        *) command python3 "$@";;
    esac
}
cat() {
    if [[ "$*" == /sys/fs/cgroup/*/memory.current ]]; then echo 1048576; else command cat "$@"; fi
}
measure fixture 1 "$WORK/app"
cat "$RUNS_TSV"
'''
            return shell(script)

    def test_measure_end_validity_and_timing(self):
        for mode in ('ok', 'main-died-at-20', 'late-map', 'late-elapsed', 'no-windows', 'replaced-window', 'resources-low'):
            result = self.measure(mode)
            self.assertEqual(result.returncode == 0, mode == 'ok', (mode, result.stdout, result.stderr))
            if mode == 'ok':
                # Probe mapped at 100.1, discovery/baseline clock is 105.0.
                self.assertIn('map_s=0.100000000', result.stdout)
                self.assertIn('idle_interval_s=55.000000000', result.stdout)
                self.assertIn('windows=1', result.stdout)
            else:
                self.assertNotIn('rss_mib=', result.stdout)

    def test_build_anchored_from_other_cwd(self):
        source = (BENCH / 'compare.sh').read_text()
        lines = [line.strip() for line in source.splitlines() if 'cargo build ' in line]
        with tempfile.TemporaryDirectory() as directory:
            for line in lines:
                result = shell(f'cd {directory!r}\nREPO={str(BENCH.parent)!r}\nBUILD_RUN=\n'
                               + 'cargo() { printf "%s\\n" "$@"; }\n' + line)
                args = result.stdout.splitlines()
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn('--manifest-path', args)
                self.assertIn(str(BENCH.parent / 'Cargo.toml'), args)


if __name__ == '__main__':
    unittest.main()
