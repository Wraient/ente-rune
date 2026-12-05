#!/usr/bin/env python3
"""Shell/FS fixtures and real observer deadlines. Never launch apps."""
import base64
import contextlib
import ctypes
import hashlib
import io
import importlib.util
import os
import signal
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

BENCH = Path(__file__).resolve().parents[1]


def load(name):
    spec = importlib.util.spec_from_file_location(name, BENCH / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    # Read source directly: same-size mutations within one second must not reuse pyc.
    exec(compile((BENCH / f'{name}.py').read_text(), str(BENCH / f'{name}.py'), 'exec'), module.__dict__)
    return module


def function(name):
    source = (BENCH / 'compare.sh').read_text()
    return name + '() {' + source.split(name + '() {', 1)[1].split('\n}', 1)[0] + '\n}\n'


def shell(source, *args):
    return subprocess.run(['bash', '-c', 'set -euo pipefail\n' + source, 'fixture', *args],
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
             patch.object(guard.select, 'poll') as poll, \
             patch.object(guard, 'identity', return_value='new'), \
             patch.object(guard.signal, 'pidfd_send_signal') as send:
            poll.return_value.poll.return_value = [(42, guard.select.POLLIN)]
            self.assertTrue(guard.guard('stop', 123, 'old'))
            send.assert_not_called()
            self.assertFalse(guard.guard('alive', 123, 'old'))
            self.assertTrue(guard.guard('stop', 123, 'new'))
            send.assert_called_once_with(42, guard.signal.SIGTERM)

    def test_resource_refusals(self):
        funcs = function('disk_available_kib') + function('require_resources')
        for mode in ('df-fail', 'df-garbage', 'disk-low', 'work-low', 'mem-low', 'mem-garbage', 'ok'):
            script = funcs + r'''
log() { echo "$*" >&2; }
REPO=/checkout; WORK=/samples
df() {
    if [ "$MODE" = work-low ] && [ "${@: -1}" = /samples ]; then printf 'Avail\n1\n'; return; fi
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
'''
        self.assertEqual(shell(script + "check_app_env").returncode, 0)
        script += r'''
APP_ENV=$(printf '%s\n' "$APP_ENV" | grep -v '^HOME=')
check_app_env
'''
        self.assertNotEqual(shell(script).returncode, 0)

    def measure(self, mode):
        with tempfile.TemporaryDirectory(prefix="literal-${USER}-") as directory:
            funcs = ''.join(function(n) for n in ('check_uint', 'check_app_env', 'check_listeners', 'validate_window_end', 'observer_failed', 'frame_count', 'measure_steady', 'measure'))
            script = 'REPO="$1"; WORK="$2"; MODE="$3"\n' + funcs + r'''
RUNS_TSV="$WORK/rows"; : > "$RUNS_TSV"
IDLE_S=60; WARMUP_S=60; STEADY_S=60; FIXTURE_ONLY=; KEEP=0; PATH="$WORK/bin:/usr/bin:/bin"; LANG=C
ORIG_DBUS=fixture; ORIG_XDGR=/fixture/runtime
mkdir "$WORK/bin"
cat > "$WORK/bin/systemd-run" <<'LAUNCH'
#!/bin/bash
found=0
for arg in "$@"; do [ "$arg" != --expand-environment=no ] || found=1; done
[ "$found" = 1 ] || exit 2
while [ "$1" != -- ]; do shift; done
shift
exec "$@"
LAUNCH
chmod +x "$WORK/bin/systemd-run"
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
mcookie() { echo 0123456789abcdef0123456789abcdef; }
xauth() { [ "$1" = -f ] && [ "$2" = "$XAUTHORITY" ] || return 1; cat > "$WORK/auth-input"; }
Xvnc() {
    local found=0
    while [ $# -gt 0 ]; do
        if [ "$1" = -auth ]; then shift; [ "$1" = "$XAUTHORITY" ] || return 1; found=1; fi
        shift
    done
    [ "$found" = 1 ] && [ -s "$WORK/auth-input" ] || return 1
    touch "$WORK/auth-checked"
    exec /usr/bin/sleep 30
}
xdpyinfo() { :; }; ss() { echo header; }; import() { touch "$WORK/shot-delay"; }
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
        "$@"
    fi
    return 0
}
# Fixture executable records exactly the environment the production launch gives it.
cat > "$WORK/app" <<'APP'
#!/bin/bash
/usr/bin/env > "$HOME/env"
echo "$$" > "$HOME/pid"
echo ready > "$HOME/../app-checkpoint"
exec /usr/bin/sleep 30
APP
chmod +x "$WORK/app"
export ELECTRON_OVERRIDE_DIST_PATH=/unwanted LD_PRELOAD= RUNE_OVERRIDE=/unwanted
sleep() { :; }
kill() { builtin kill "$@"; }
cgroup_of_scope() { echo fixture; }
cgroup_procs() { read -r -t 2 _ <> "$WORK/app-checkpoint" || return 1; printf '999999\n'; cat "$HOME/pid"; }
read_app_env() {
    cat "$HOME/env"
}
cpu_usage_usec() {
    local n=0; [ ! -f "$WORK/cpu-read" ] || n=$(cat "$WORK/cpu-read")
    echo $((n+1)) > "$WORK/cpu-read"
    case "$n" in
        0) echo 1000000;; 1) if [ "$MODE" = post-counter-decreases ]; then echo 999999; else echo 1040000; fi;; 2) echo 2000000; [ "$MODE" != steady-cpu-read-error ];;
        *) case "$MODE" in steady-counter-bad) echo bad;; steady-counter-decreases) echo 1999000;; *) echo 2002000;; esac;;
    esac
}
timeout() {
    [ "$1" = --foreground ] && [ "$2" = --signal=TERM ] && [ "$3" = --kill-after=1s ] && [ "$4" = 1s ] || return 2
    shift 4; "$@"
}
date() { echo wall-clock-must-not-be-used >&2; return 1; }
monotonic_ns() {
    if [ -f "$WORK/shot-delay" ]; then echo 164000000000; return; fi
    local n=0
    [ ! -f "$WORK/clock" ] || n=$(cat "$WORK/clock")
    echo $((n+1)) > "$WORK/clock"
    case "$n" in
        8) if [ "$MODE" = steady-observation-late ]; then echo 227000000000; elif [ "$MODE" = warmup-late ]; then echo 227100000000; else echo 225100000000; fi;;
        4) echo 160500000000;;
        5) if [ "$MODE" = steady-clock-read-error ]; then echo 165000000000; return 1; elif [ "$MODE" = steady-clock-bad ]; then echo bad; elif [ "$MODE" = warmup-late ]; then echo 167000000000; else echo 165000000000; fi;;
        6) echo 165250000000;;
        7) if [ "$MODE" = steady-short ]; then echo 224000000000; elif [ "$MODE" = steady-long ] || [ "$MODE" = warmup-late ]; then echo 227000000000; else echo 225000000000; fi;;
        3) if [ "$MODE" = late-probes ]; then echo 164000000000; elif [ "$MODE" = late-baseline ]; then echo 160300000000; elif [ "$MODE" = distinct-observation ]; then echo 160500000000; else echo 160000000000; fi;;
        0) [ -f "$WORK/probe-ready-$label-$run" ] || return 1; echo 100000000000;;
        1) if [ "$MODE" = late-baseline ]; then echo 160100000000; elif [ "$MODE" = near-deadline ]; then echo 159500000000; else echo 105000000000; fi;;
        *) if [ "$MODE" = late-elapsed ]; then echo 162000000000; elif [ "$MODE" = late-baseline ]; then echo 160200000000; else echo 160000000000; fi;;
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
                if [ -f "$WORK/window-read" ] && [ "$MODE" = steady-window-lost ]; then echo '43 helper'; return; fi
                touch "$WORK/window-read"
                case "$MODE" in no-windows) :;; replaced-window) echo '43 helper';; *) echo '42 fixture';; esac
            fi;;
        */process_guard.py)
            if [ -f "$WORK/alive-read" ] && [ "$MODE" = steady-main-lost ]; then return 1; fi
            touch "$WORK/alive-read"
            [ "$MODE" != main-died-at-20 ];;
        */frame_count.py)
            [ "$3" = "$WORK/frames-$label-$run.jsonl" ] || return 2
            [ "$MODE" != frame-read-fails ] || return 2
            if [ -f "$WORK/frame-read" ]; then
                # Final frame observation must precede the final CPU read/clock.
                [ "$(cat "$WORK/cpu-read")" = 3 ] && [ "$(cat "$WORK/clock")" = 7 ] || return 2
                case "$MODE" in frame-final-fails) return 124;; frame-decreases) echo 6;; frame-increase) echo 9;; *) echo 7;; esac
            else
                # Baseline frame observation must precede the baseline CPU read/start clock.
                [ "$(cat "$WORK/cpu-read")" = 2 ] && [ "$(cat "$WORK/clock")" = 5 ] || return 2
                echo 7
            fi
            touch "$WORK/frame-read";;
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
[ -f "$WORK/auth-checked" ]
'''
            result = shell(script, str(BENCH.parent), directory, mode)
            rows = Path(directory, 'rows')
            result.rows = rows.read_text() if rows.exists() else ''
            return result

    def test_measure_end_validity_and_timing(self):
        for mode in ('ok', 'main-died-at-20', 'late-map', 'late-elapsed', 'no-windows', 'replaced-window', 'resources-low', 'late-probes', 'late-baseline', 'near-deadline', 'distinct-observation', 'warmup-late', 'steady-short', 'steady-long', 'steady-counter-bad', 'steady-counter-decreases', 'steady-window-lost', 'steady-main-lost', 'frame-read-fails', 'frame-decreases', 'post-counter-decreases', 'steady-cpu-read-error', 'steady-clock-read-error', 'steady-clock-bad', 'steady-observation-late'):
            result = self.measure(mode)
            self.assertEqual(result.returncode == 0, mode in ('ok', 'distinct-observation'), (mode, result.stdout, result.stderr))
            if mode in ('ok', 'distinct-observation'):
                # Probe mapped at 100.1, discovery/baseline clock is 105.0.
                self.assertIn('map_s=0.100000000', result.stdout)
                self.assertIn('post_map_interval_s=55.000000000', result.stdout)
                self.assertIn('windows=1', result.stdout)
                self.assertIn('cpu_post_map_s=0.040000', result.stdout)
                self.assertIn('elapsed_s=60.000000000', result.stdout)
                self.assertIn('cpu_steady_s=0.002000', result.stdout)
                self.assertIn('steady_interval_s=60.000000000', result.stdout)
                self.assertIn('warmup_elapsed_s=60.000000000', result.stdout)
                self.assertIn('steady_frames=0', result.stdout)
                self.assertIn('observed_s=' + ('60.500000000' if mode == 'distinct-observation' else '60.000000000'), result.stdout)
            else:
                self.assertNotIn('rss_mib=', result.stdout)

    def test_final_frame_timeout_rejects_without_a_tsv_row(self):
        result = self.measure('frame-final-fails')
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertEqual(result.rows, '')
        self.assertIn('native-frame reader timed out', result.stderr)

    def test_positive_frame_delta_uses_labelled_reader_path_inside_cpu_window(self):
        result = self.measure('frame-increase')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn('steady_frames=2', result.stdout)

    def test_native_frame_counter_distinguishes_zero_missing_and_torn_records(self):
        counter = load('frame_count')
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory, 'frames.jsonl')
            header = '{"type":"header","clock":"wall"}\n'
            path.write_text(header)
            self.assertEqual(counter.count_frames(path), 0)
            path.write_text(header + '{"t":0,"n":1}\n{"t":2,"n":2}\n{"t":3')
            self.assertEqual(counter.count_frames(path), 3)
            for bad in ['', '{"type":"header","clock":"virtual"}\n',
                        header + 'broken\n', header + '{"t":0,"n":true}\n',
                        header + '{"t":NaN,"n":1}\n', header + '{"n":1}\n']:
                path.write_text(bad)
                with self.assertRaises(ValueError):
                    counter.count_frames(path)
            path.unlink()
            result = subprocess.run(['python3', '-I', str(BENCH / 'frame_count.py'), str(path)],
                                    capture_output=True, text=True)
            self.assertEqual(result.returncode, 2)
            self.assertEqual(result.stdout, '')
            self.assertNotIn(directory, result.stderr)

    def test_native_frame_reader_times_out_a_source_that_never_reaches_eof(self):
        with tempfile.TemporaryDirectory() as directory:
            fifo = Path(directory, 'frames-rune-fixture-300-1.jsonl')
            os.mkfifo(fifo)
            for mode in ('fifo', 'ignores-term'):
                setup = 'log() { echo "$*" >&2; }; REPO="$1"; WORK="$2"; label=rune-fixture-300; run=1\n'
                if mode == 'ignores-term':
                    binary = Path(directory, 'python3')
                    binary.write_text("#!/bin/bash\ntrap '' TERM\nexec /usr/bin/sleep 30\n")
                    binary.chmod(0o700)
                    setup += 'export PATH="$WORK:$PATH"\n'
                process = subprocess.Popen(['bash', '-c', 'set -euo pipefail\n' + setup +
                                            function('observer_failed') + function('frame_count') + '\nframe_count\n',
                                            'fixture', str(BENCH.parent), directory],
                                           text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                           start_new_session=True)
                try:
                    out, err = process.communicate(timeout=4)
                except subprocess.TimeoutExpired:
                    os.killpg(process.pid, signal.SIGKILL)
                    process.communicate()
                    self.fail(f'{mode}: reader deadline did not terminate the observer')
                self.assertIn(process.returncode, (124, 137), (mode, err))
                self.assertEqual(out, '')

    def test_window_probes_time_out_before_the_cleanup_boundary(self):
        source = (BENCH / 'compare.sh').read_text()
        for marker in ('windows-steady-$label-$run.err', 'windows-$label-$run.err'):
            line = next(line for line in source.splitlines() if marker in line)
            # Exercise each production invocation and its actual rejection path.
            if line.lstrip().startswith('if WINDOWS='):
                line += '\n observer_failed "$?" post-map-window; return 1; fi'
            with tempfile.TemporaryDirectory() as directory:
                binary = Path(directory, 'python3')
                binary.write_text("#!/bin/bash\ntouch \"$WORK/xprobe-entered\"\ntrap '' TERM\nexec /usr/bin/sleep 30\n")
                binary.chmod(0o700)
                script = ('WORK="$1"; REPO="$1"; label=fixture; run=1; export WORK; export PATH="$WORK:$PATH"\n'
                          'log() { echo "$*" >&2; };\n' + function('observer_failed') +
                          'probe() {\n' + line + '\n}; probe\n')
                process = subprocess.Popen(['bash', '-c', script, 'fixture', directory],
                                           text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                           start_new_session=True)
                try:
                    out, err = process.communicate(timeout=4)
                except subprocess.TimeoutExpired:
                    os.killpg(process.pid, signal.SIGKILL)
                    process.communicate()
                    self.fail(f'{marker}: window observer escaped its deadline')
                self.assertNotEqual(process.returncode, 0, err)
                self.assertIn('reader timed out', err)
                self.assertEqual(out, '')
                self.assertTrue(Path(directory, 'xprobe-entered').exists())

    def test_observer_diagnostics_distinguish_timeout_from_bad_data(self):
        for status in (2, 124, 137):
            result = shell('log() { echo "$*" >&2; };\n' + function('observer_failed') +
                           f'\nobserver_failed {status} fixture')
            self.assertEqual(result.returncode, status)
            self.assertIn('timed out' if status in (124, 137) else 'malformed data', result.stderr)

    def test_electron_frames_are_unavailable_not_zero(self):
        result = shell(function('observer_failed') + function('frame_count') +
                       'label=electron-signed-out; python3() { echo should-not-run; return 2; }; frame_count')
        self.assertEqual(result.returncode, 0)
        self.assertEqual(result.stdout, 'NA\n')

    def test_fixture_mode_does_not_prepare_or_launch_electron(self):
        setup = function('prepare_apps') + '\nprepare_apps\n'
        dispatch = function('run_cases') + '\nrun_cases\n'
        for fixture, labels in [('0', ['rune-fixture-0']), ('', ['electron-signed-out', 'rune-signed-out'])]:
            script = ('FIXTURE_ONLY="$1"; RUNS=2; WORK=/samples; RQ_BIN=/rune; APPIMAGE=/electron\n'
                      'prepare_electron() { echo prepare-electron; }; prepare_rune() { echo prepare-rune; }\n'
                      'measure() { echo "$1:$2"; shift 2; printf "arg=%s\\n" "$@"; }\n' + setup + dispatch +
                      'printf "label=%s\\n" "${LABELS[@]}"\n')
            result = shell(script, fixture)
            self.assertEqual(result.returncode, 0, result.stderr)
            expected = ['prepare-rune'] if fixture else ['prepare-electron', 'prepare-rune']
            order = [(label, run) for run in (1, 2)
                     for label in (labels if run == 1 else list(reversed(labels)))]
            for label, run in order:
                expected.append(f'{label}:{run}')
                if label.startswith('electron-'):
                    expected.append('arg=/electron')
                else:
                    expected.append('arg=/rune')
                    if fixture:
                        expected.extend(['arg=--fixture', 'arg=0'])
                    expected.extend(['arg=--native', 'arg=--trace',
                                     f'arg=/samples/frames-{label}-{run}.jsonl'])
            expected.extend('label=' + label for label in labels)
            self.assertEqual(result.stdout.splitlines(), expected)

    def test_fixed_steady_duration_is_sixty_seconds(self):
        prefix = (BENCH / 'compare.sh').read_text().split('REPO=', 1)[0]
        result = shell(prefix + '\nprintf "%s\\n" "$STEADY_S"')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, '60\n')

    def test_supplied_binary_rejects_executable_directory(self):
        with tempfile.TemporaryDirectory() as directory:
            binary = Path(directory, 'app')
            binary.write_text('#!/bin/sh\n')
            binary.chmod(0o700)
            for path, valid in [(directory, False), (str(binary), True)]:
                result = shell('RUNE_BIN="$1"; log() { :; };\n' +
                               function('prepare_rune') + '\nprepare_rune\n', path)
                self.assertEqual(result.returncode == 0, valid, result.stderr)

    def test_status_preview_drains_and_cleanup_skips_unconfirmed_wait(self):
        source = (BENCH / 'compare.sh').read_text()
        assignment = next(line for line in source.splitlines() if line.startswith('DIRTY='))
        result = shell('REPO=.\ngit() { for ((i=0; i<20000; i++)); do echo changed-path; done; }\n'
                       + assignment + '\ntest "$(printf \'%s\\n\' "$DIRTY" | wc -l)" = 5')
        self.assertEqual(result.returncode, 0, result.stderr)
        result = shell(function('cleanup_processes') + r'''
SCOPE_UNIT=; SDRUN_PID=1; XPROBE_PID=2; XVNC_PID=3
stop_owned() { return 1; }
wait() { echo unsafe-wait; }
cleanup_processes
''')
        self.assertNotEqual(result.returncode, 0)
        self.assertNotIn('unsafe-wait', result.stdout)

    def test_argument_validation_before_setup(self):
        prefix = (BENCH / 'compare.sh').read_text().split('REPO=', 1)[0]
        for args, valid in [(['--runs', '0'], False), (['--runs', '-1'], False),
                            (['--idle', '0'], False), (['--runs', '2', '--idle', '0.5'], False),
                            (['--fixture-only', '0'], True), (['--fixture-only', ''], False), (['--fixture-only', '-1'], False), (['--fixture-only', '10000001'], False), (['--rune-bin', 'file'], False), (['--fixture-only', '3', '--rune-bin', 'file'], True), (['--warmup', '59'], False), (['--warmup', ''], False), (['--idle', '120'], True), (['--idle', '2', '--warmup', '2'], True), (['--idle', '1'], True), (['--idle', '1.5'], True)]:
            result = shell(prefix + '\necho accepted', *args)
            self.assertEqual(result.returncode == 0, valid, result.stderr)

    def test_download_verified_before_cache_publication(self):
        source = (BENCH / 'compare.sh').read_text()
        block = function('verify_appimage') + function('prepare_electron') + '\nprepare_electron\n'
        digest = base64.b64encode(hashlib.sha512(b'ok').digest()).decode()
        for mode, valid in [('bad-download', False), ('ok', True), ('bad-copy', False)]:
            with tempfile.TemporaryDirectory() as directory:
                script = r'''
WORK="$1"; CACHE_DIR="$WORK/cache"; mkdir "$CACHE_DIR"
APPIMAGE="$CACHE_DIR/app"; APP_SIZE=2; APP_SHA512_B64="$2"; MODE="$3"; APP_URL=fixture
log() { :; }; need() { :; }
curl() { if [ "$MODE" = bad-download ]; then printf bad > "$3"; else printf ok > "$3"; fi; }
cp() { if [ "$MODE" = bad-copy ]; then printf bad > "$2"; else command cp "$@"; fi; }
''' + block
                result = shell(script, directory, digest, mode)
                self.assertEqual(result.returncode == 0, valid, result.stderr)
                cached = Path(directory, 'cache', 'app')
                if mode == 'bad-download':
                    self.assertFalse(cached.exists())
                else:
                    self.assertEqual(cached.read_bytes(), b'ok')

    def test_failed_and_interrupted_transfer_removes_staged_file(self):
        source = (BENCH / 'compare.sh').read_text()
        block = function('verify_appimage') + function('prepare_electron') + '\nprepare_electron\n'
        digest = base64.b64encode(hashlib.sha512(b'ok').digest()).decode()
        for mode in ('failure', 'interrupt'):
            with tempfile.TemporaryDirectory() as directory:
                script = function('on_exit') + r'''
WORK="$1/work"; CACHE_DIR="$1/cache"; mkdir "$WORK" "$CACHE_DIR"
APPIMAGE="$CACHE_DIR/app"; APP_SIZE=2; APP_SHA512_B64="$2"; MODE="$3"; APP_URL=fixture
KEEP=0; DL=
cleanup_processes() { :; }; log() { :; }; need() { :; }
trap on_exit EXIT
trap 'exit 143' TERM
curl() {
    touch "$WORK/../curl-entered"
    printf partial > "$3"
    if [ "$MODE" = interrupt ]; then kill -TERM $$; else return 1; fi
}
''' + block
                result = shell(script, directory, digest, mode)
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual(list(Path(directory, 'cache').iterdir()), [])
                self.assertTrue(Path(directory, 'curl-entered').exists())

    def test_pidfd_prerequisite_and_bounded_stop(self):
        guard = load('process_guard')
        with patch.object(guard.os, 'pidfd_open', return_value=42), patch.object(guard.os, 'close'), \
             patch.object(guard.signal, 'pidfd_send_signal'), patch.object(guard.sys, 'argv', ['guard', 'check']):
            self.assertEqual(guard.main(), 0)
        source = (BENCH / 'compare.sh').read_text().split('APP_URL=', 1)[0]
        result = shell('python3() { return 1; }\n' + source + '\necho accepted')
        self.assertNotEqual(result.returncode, 0)
        self.assertNotIn('accepted', result.stdout)
        with patch.object(guard.os, 'pidfd_open', side_effect=AttributeError), \
             patch.object(guard.sys, 'argv', ['guard', 'check']), contextlib.redirect_stderr(io.StringIO()):
            self.assertEqual(guard.main(), 1)
        with patch.object(guard.os, 'pidfd_open', return_value=42), patch.object(guard.os, 'close'), \
             patch.object(guard, 'identity', return_value='same'), \
             patch.object(guard.select, 'poll') as poll, \
             patch.object(guard.signal, 'pidfd_send_signal') as send:
            poll.return_value.poll.side_effect = [[], [(42, 1)]]
            self.assertTrue(guard.guard('stop', 1, 'same'))
            self.assertEqual([c.args[1] for c in send.call_args_list], [guard.signal.SIGTERM, guard.signal.SIGKILL])
            poll.return_value.poll.side_effect = [[], []]
            self.assertFalse(guard.guard('stop', 1, 'same'))
            self.assertEqual([c.args for c in poll.return_value.poll.call_args_list], [(2000,), (2000,), (2000,), (2000,)])

    def test_cgroup_stat_errors_and_private_diagnostics(self):
        memory = load('proctree')
        for error, expected in [(PermissionError(), 2), (b'bad stat', 2), (FileNotFoundError(), 0)]:
            def proc_open(path, *args):
                if path == '/proc/2/stat':
                    if isinstance(error, Exception):
                        raise error
                    return io.BytesIO(error)
                if path == '/proc/1/stat':
                    return io.BytesIO(b'1 (fixture) S 0')
                if path.endswith('/cmdline'):
                    return io.BytesIO(b'app --credential=fixture-secret')
                raise AssertionError(path)
            out = io.StringIO()
            with patch.object(memory.sys, 'argv', ['probe', '--cgroup', 'fixture']), \
                 patch.object(memory.os.path, 'isfile', return_value=True), \
                 patch.object(memory, 'pids_in_cgroup', return_value=['1', '2']), \
                 patch.object(memory, 'rss_of', return_value=10), patch.object(memory, 'pss_of', return_value=5), \
                 patch('builtins.open', side_effect=proc_open), contextlib.redirect_stdout(out):
                self.assertEqual(memory.main(), expected)
            self.assertNotIn('fixture-secret', out.getvalue())
            self.assertIn('TOTAL NA NA 0' if expected == 2 else 'TOTAL 10 5 1', out.getvalue())

    def test_workdir_and_non_directory_bases(self):
        guard = load('profile_guard')
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            base = root / 'cache'
            base.mkdir()
            guard.check_workdir(root / 'work', [base])
            for work in (base, base / 'ente-compare.x', root):
                with self.assertRaisesRegex(ValueError, 'overlaps'):
                    guard.check_workdir(work, [base])
            alias = root / 'alias'
            alias.symlink_to(base, target_is_directory=True)
            with self.assertRaisesRegex(ValueError, 'overlaps'):
                guard.check_workdir(alias / 'work', [base])
            base.rmdir()
            base.touch()
            with self.assertRaisesRegex(ValueError, 'not a directory'):
                guard.snapshot([base])
            base.unlink()
            self.assertEqual(guard.snapshot([base]), [])

    def test_missing_tool_cleans_workdir(self):
        source = (BENCH / 'compare.sh').read_text().split('# --- provenance', 1)[0]
        with tempfile.TemporaryDirectory() as directory:
            script = r'''
export TMPDIR="$1"
set --
python3() { :; }
command() { if [ "$1" = -v ] && [ "$2" = Xvnc ]; then return 1; fi; builtin command "$@"; }
''' + source
            result = shell(script, directory)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn('missing: Xvnc', result.stderr)
            self.assertEqual(list(Path(directory).iterdir()), [])

    def test_setup_rejects_real_profile_overlap(self):
        source = (BENCH / 'compare.sh').read_text().split('# --- provenance', 1)[0]
        source = '\n'.join('REPO="$FIXTURE_REPO"' if line.startswith('REPO=') else line
                           for line in source.splitlines())
        with tempfile.TemporaryDirectory() as directory:
            script = r'''
export TMPDIR="$1" XDG_CACHE_HOME="$1"
FIXTURE_REPO="$2"
set --
python3() { if [[ "$2" == */process_guard.py ]]; then return 0; fi; command python3 "$@"; }
command() { if [ "$1" = -v ]; then return 0; fi; builtin command "$@"; }
systemd-run() { echo --expand-environment=BOOL; }
''' + source
            result = shell(script, directory, str(BENCH.parent))
            self.assertNotEqual(result.returncode, 0)
            self.assertIn('overlaps a real XDG profile tree', result.stderr)
            self.assertEqual(list(Path(directory).iterdir()), [])

    def test_literal_args_support_required(self):
        source = function('require_literal_args') + 'log() { :; }\n'
        for support in (True, False):
            result = shell(source + 'systemd-run() { echo "' +
                           ('--expand-environment=BOOL' if support else 'old manager') +
                           '"; }\nrequire_literal_args')
            self.assertEqual(result.returncode == 0, support)

    def test_xprobe_readiness_and_monotonic_timestamp(self):
        probe = load('xprobe')
        class Function:
            def __call__(self, *args): return 0
        class Xlib:
            XCloseDisplay = Function()
        for failure in (FileExistsError('private/path'), PermissionError('private/path'), 'write', None):
            out, err = io.StringIO(), io.StringIO()
            with patch.object(probe.sys, 'argv', ['probe', '--wait', '1', '--ready', 'private/path', '--timestamp']), \
                 patch.object(probe.ctypes, 'CDLL', return_value=Xlib()), \
                 patch.object(probe, '_install_handler'), patch.object(probe, '_open', return_value=(1, 1)), \
                 patch.object(probe, '_one_shot', return_value=['42 fixture']), \
                 patch('builtins.open', side_effect=None if failure == 'write' else failure) as opened, \
                 patch.object(probe.time, 'monotonic', side_effect=[0, 0.5]), \
                 patch.object(probe.time, 'monotonic_ns', return_value=123), \
                 patch.object(probe.time, 'time_ns', side_effect=AssertionError('wall clock')), \
                 contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
                if failure == 'write':
                    opened.return_value.__enter__.return_value.write.side_effect = OSError('private/path')
                self.assertEqual(probe.main(), 2 if failure else 0)
            opened.assert_called_once_with('private/path', 'x')
            self.assertNotIn('private/path', err.getvalue())
            if not failure:
                self.assertEqual(out.getvalue(), '123 42 fixture\n')

    def test_xprobe_deadline_and_destroyed_name(self):
        probe = load('xprobe')
        class Function:
            def __init__(self, call=lambda *args: 0): self.call = call
            def __call__(self, *args): return self.call(*args)
        class Xlib: pass
        x = Xlib()
        x.XCloseDisplay = Function()
        for now, expected in [(0.5, 0), (1.1, 1)]:
            with patch.object(probe.sys, 'argv', ['probe', '--wait', '1']), \
                 patch.object(probe.ctypes, 'CDLL', return_value=x), \
                 patch.object(probe, '_install_handler'), patch.object(probe, '_open', return_value=(1, 1)), \
                 patch.object(probe, '_one_shot', return_value=['42 fixture']), \
                 patch.object(probe.time, 'monotonic', side_effect=[0, now]), contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(probe.main(), expected)
        children = (ctypes.c_ulong * 4)(39, 40, 41, 42)
        def tree(_display, _root, _parent, _returned, kids, count):
            ctypes.cast(kids, ctypes.POINTER(ctypes.POINTER(ctypes.c_ulong)))[0] = children
            count._obj.value = 4
            return 1
        def attrs(_display, _wid, result):
            result._obj.width = 0 if _wid in (39, 40) else 400
            result._obj.height = 0 if _wid in (39, 41) else 300
            result._obj.map_state = probe.IsViewable
            return 1
        x.XQueryTree = Function(tree); x.XGetWindowAttributes = Function(attrs)
        x.XFree = Function(); x.XSync = Function()
        x.XFetchName = Function()
        self.assertEqual(probe._one_shot(x, 1, 1), ['42 '])
        def title(_display, _wid, result):
            result._obj.value = b'Ente\nPhotos\rTitle'
            return 1
        x.XFetchName = Function(title)
        self.assertEqual(probe._one_shot(x, 1, 1), ['42 Ente Photos Title'])
        def gone(*_args):
            probe._error_seen['count'] += 1
            return 0
        x.XFetchName = Function(gone)
        self.assertEqual(probe._one_shot(x, 1, 1), [])

    def test_build_anchored_from_other_cwd(self):
        source = (BENCH / 'compare.sh').read_text()
        lines = [line.strip() for line in source.splitlines() if 'cargo build ' in line]
        with tempfile.TemporaryDirectory() as directory:
            for line in lines:
                repo = str(Path(directory) / "repo\\withbackslash")
                result = shell('cd "$1"\nREPO="$2"\nBUILD_RUN=\n'
                               + 'cargo() { printf "%s\\n" "$@"; }\n' + line, directory, repo)
                args = result.stdout.splitlines()
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn('--manifest-path', args)
                self.assertIn(str(Path(repo) / 'Cargo.toml'), args)


if __name__ == '__main__':
    unittest.main()
