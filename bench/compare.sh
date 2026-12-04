#!/usr/bin/env bash
# bench/compare.sh — reproducible first-screen comparison:
#   official Ente Photos Desktop v2.0.0 (AppImage) vs this repo's ente-desktop.
#
# What it measures, per app, at the unauthenticated first screen on one machine:
#   start to first window (s, existing page cache), RSS/PSS summed over the whole cgroup at the end of the requested --idle
#   window (60 s by default, MiB), cumulative CPU since process start (s, cgroup cpu.stat
#   lifetime counter, includes startup) AND idle CPU after the first window
#   (s), on-disk/installer size (MiB). 3 warm runs each; median and range.
#
# CPU comes ONLY from the scope's cpu.stat. There is no per-process CPU
# summation and no snapshot fallback: if scope creation or any cpu.stat
# read fails, the row fails and the harness exits non-zero. Memory comes
# from bench/proctree.py over cgroup.procs (RSS/PSS only, never CPU).
#
# Method: a private Xvnc headless display per run (never the user's screen;
# RFB TCP disabled, X11 TCP disabled, Unix socket only) with isolated
# HOME/XDG_*/XDG_RUNTIME_DIR per run. This separates profiles for cooperating
# apps; it is not filesystem confinement. Profile separation is
# asserted per run: live-environ check when readable, plus filesystem
# proof (profile writes land inside the run dir; the real profile's
# *ente* paths are untouched since run start). Each app runs
# in its own systemd user scope: CPU includes exited children; memory is a
# live snapshot of the whole scope. Stopping the scope reaps orphans.
# First window comes from bench/xprobe.py on a persistent X connection;
# memory comes from bench/proctree.py over cgroup.procs.
#
# The two first screens are NOT like-for-like (Electron shows its login
# card, ente-rune boots into the signed-out gallery shell): see
# bench/COMPARISON.md. Quote the numbers only with that caveat.
#
# Usage: bench/compare.sh [--runs N] [--idle S] [--keep]
# Output: human-readable log on stdout; raw per-run numbers inline.
# The AppImage is cached under ${XDG_CACHE_HOME:-~/.cache}/ente-bench and
# re-verified (size + SHA-512) on reuse. On success the per-run work dir is
# removed (it holds logs, screenshots and process trees); --keep
# retains it. Exit non-zero when any run fails or a sample is incomplete:
# failed runs are never recorded as valid rows.
set -euo pipefail

RUNS=3
IDLE_S=60
KEEP=0
while [ $# -gt 0 ]; do
    case "$1" in
        --runs) RUNS="$2"; shift 2 ;;
        --idle) IDLE_S="$2"; shift 2 ;;
        --keep) KEEP=1; shift ;;
        *) echo "usage: bench/compare.sh [--runs N] [--idle S] [--keep]" >&2; exit 2 ;;
    esac
done

[[ "$RUNS" =~ ^[1-9][0-9]*$ ]] || { echo "--runs requires a positive integer" >&2; exit 2; }
[[ "$IDLE_S" =~ ^[0-9]+([.][0-9]+)?$ ]] && awk -v idle="$IDLE_S" 'BEGIN {exit !(idle >= 1)}' || { echo "--idle requires at least one second" >&2; exit 2; }

REPO="$(cd "$(dirname "$0")/.." && pwd)"
python3 -I "$REPO/bench/process_guard.py" check
APP_URL="https://github.com/ente/photos-desktop/releases/download/v2.0.0/ente-2.0.0-x86_64.AppImage"
APP_SHA512_B64="232JDuPN6syMDPctKLQBSQiOoFr3IYJEGUNju47awKtEN41eMZikf6/cjkNExwBb+qs2bkKisM9oK2QaKILzVw=="
APP_SIZE=185427880
CACHE_DIR="${XDG_CACHE_HOME:-$HOME/.cache}/ente-bench"
APPIMAGE="$CACHE_DIR/ente-2.0.0-x86_64.AppImage"
WORK=""
DL=""
XVNC_PID=""
SCOPE_UNIT=""
SDRUN_PID=""
XPROBE_PID=""
# The user bus address before per-run isolation rewrites it; every
# systemctl/systemd-run call goes through on_bus so it still reaches the
# user manager after XDG_RUNTIME_DIR/DBUS_* are redirected for the app.
ORIG_DBUS="${DBUS_SESSION_BUS_ADDRESS:-}"
ORIG_XDGR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"
# Real user dirs, captured before per-run isolation rewrites them. The
# filesystem isolation proof compares the real profile against these.
REAL_XDG_CONFIG_HOME="${XDG_CONFIG_HOME:-$HOME/.config}"
REAL_XDG_DATA_HOME="${XDG_DATA_HOME:-$HOME/.local/share}"
REAL_XDG_STATE_HOME="${XDG_STATE_HOME:-$HOME/.local/state}"
REAL_XDG_CACHE_HOME="${XDG_CACHE_HOME:-$HOME/.cache}"
on_bus() {
    DBUS_SESSION_BUS_ADDRESS="$ORIG_DBUS" XDG_RUNTIME_DIR="$ORIG_XDGR" "$@"
}

log() { printf '%s\n' "$*"; }
need() { command -v "$1" >/dev/null || { echo "missing: $1" >&2; exit 1; }; }

process_identity() {
    python3 -I "$REPO/bench/process_guard.py" identity "$1"
}

stop_owned() {
    python3 -I "$REPO/bench/process_guard.py" stop "$1" "$2"
}

cleanup_processes() {
    local cleanup_rc=0
    if [ -n "$SCOPE_UNIT" ]; then
        if ! on_bus systemctl --user stop "$SCOPE_UNIT"; then
            log "failed to stop owned scope $SCOPE_UNIT — rejecting" >&2
            cleanup_rc=1
        fi
        SCOPE_UNIT=""
    fi
    if [ -n "$SDRUN_PID" ]; then
        if stop_owned "$SDRUN_PID" "${SDRUN_IDENTITY:-}"; then wait "$SDRUN_PID" 2>/dev/null || true; else cleanup_rc=1; fi
        SDRUN_PID=""
    fi
    if [ -n "$XPROBE_PID" ]; then
        if stop_owned "$XPROBE_PID" "${XPROBE_IDENTITY:-}"; then wait "$XPROBE_PID" 2>/dev/null || true; else cleanup_rc=1; fi
        XPROBE_PID=""
    fi
    if [ -n "$XVNC_PID" ]; then
        if stop_owned "$XVNC_PID" "${XVNC_IDENTITY:-}"; then wait "$XVNC_PID" 2>/dev/null || true; else cleanup_rc=1; fi
        XVNC_PID=""
    fi
    return "$cleanup_rc"
}

on_exit() {
    rc=$?
    cleanup_processes || rc=1
    if [ -n "$DL" ]; then rm -f -- "$DL" || rc=1; fi
    if [ "$rc" -ne 0 ]; then
        if [ "$KEEP" -eq 1 ]; then log "FAILED (exit $rc); kept workdir: $WORK";
        else rm -rf "$WORK"; log "FAILED (exit $rc)"; fi
    elif [ "$KEEP" -eq 1 ]; then
        log "kept workdir (--keep): $WORK"
    else
        rm -rf "$WORK"
        log "removed temporary workdir"
    fi
    exit "$rc"
}
trap on_exit EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

WORK="$(mktemp -d "${TMPDIR:-/tmp}/ente-compare.XXXXXX")"
chmod 700 "$WORK"
RUNS_TSV="$WORK/runs.tsv"
: > "$RUNS_TSV"
for c in Xvnc xdpyinfo python3 curl sha512sum stat awk sort import xauth mcookie ss systemctl systemd-run; do need "$c"; done

CPU_MODEL=$(grep -m1 'model name' /proc/cpuinfo | cut -d: -f2 | xargs)
MEM_KB=$(awk '/^MemTotal:/ {print $2}' /proc/meminfo)
KERNEL=$(uname -r)
log "machine: $CPU_MODEL | mem_kib=$MEM_KB | kernel=$KERNEL"
[ "$KEEP" -eq 0 ] || log "workdir: $WORK"

# Fail closed on older managers rather than allow a second argument expansion.
require_literal_args() {
    local help
    help=$(systemd-run --help) || return 1
    [[ "$help" == *--expand-environment=* ]] || {
        log "systemd-run requires --expand-environment=no support" >&2; return 1;
    }
}
require_literal_args
python3 -I "$REPO/bench/profile_guard.py" --workdir "$WORK" \
    "$REAL_XDG_CONFIG_HOME" "$REAL_XDG_DATA_HOME" "$REAL_XDG_STATE_HOME" "$REAL_XDG_CACHE_HOME"

# --- provenance ---------------------------------------------------------------
HEAD_REV=$(git -C "$REPO" rev-parse HEAD)
DIRTY=$(git -C "$REPO" status --porcelain | sed -n '1,5p')
log "repo HEAD: $HEAD_REV"
if [ -z "$DIRTY" ]; then log "repo dirty: no"; else log "repo dirty: yes:"; log "$DIRTY"; fi

# --- official AppImage (stable cache, re-verified on reuse) -------------------
mkdir -p "$CACHE_DIR"
chmod 700 "$CACHE_DIR"
echo "$APP_SHA512_B64" | base64 -d > "$WORK/expected.sha512raw"
EXPECTED=$(od -A n -t x1 "$WORK/expected.sha512raw" | tr -d ' \n')
verify_appimage() {
    [ -f "$1" ] || return 1
    [ "$(stat -c%s "$1")" = "$APP_SIZE" ] || return 1
    [ "$(sha512sum "$1" | awk '{print $1}')" = "$EXPECTED" ] || return 1
}
if verify_appimage "$APPIMAGE"; then
    log "electron: cached $APPIMAGE (size + sha512 re-verified, no download)"
else
    log "downloading $APP_URL"
    DL=$(mktemp "$CACHE_DIR/.download.XXXXXX")
    curl -fL -o "$DL" "$APP_URL"
    verify_appimage "$DL" || { rm -f "$DL"; echo "downloaded AppImage failed verification" >&2; exit 1; }
    mv "$DL" "$APPIMAGE"
    DL=""
fi
cp "$APPIMAGE" "$WORK/official.AppImage"
APPIMAGE="$WORK/official.AppImage"
verify_appimage "$APPIMAGE" || { echo "private AppImage failed verification" >&2; exit 1; }
chmod +x "$APPIMAGE"
log "electron: $APP_URL"
log "electron: size_bytes=$APP_SIZE sha512=$(sha512sum "$APPIMAGE" | awk '{print $1}')"

# --- ente-desktop builds ------------------------------------------------------
contention() {
    # Log names only: unrelated process arguments can contain credentials.
    ps -eo pid,comm | awk '$2 ~ /^(cargo|rustc|cc|ld|gcc|clang|lld|ld.lld)$/ {print}'
    uptime
}
log "contention before build:"; contention

disk_available_kib() {
    local output value
    output=$(df --output=avail -k "$1") || { log "disk query failed" >&2; return 1; }
    value=$(printf '%s\n' "$output" | awk 'NR == 2 && NF == 1 && $1 ~ /^[0-9]+$/ {print $1}')
    case "$value" in ''|*[!0-9]*) log "invalid disk query" >&2; return 1 ;; esac
    printf '%s\n' "$value"
}

require_resources() {
    local disk mem
    local path
    for path in "$REPO" "$WORK"; do
        disk=$(disk_available_kib "$path") || return 1
        [ "$disk" -ge 5242880 ] || { log "refusing: require at least 5 GiB free disk" >&2; return 1; }
    done
    mem=$(awk '$1 == "MemAvailable:" && $2 ~ /^[0-9]+$/ {print $2}' /proc/meminfo) || return 1
    case "$mem" in ''|*[!0-9]*) log "invalid MemAvailable" >&2; return 1 ;; esac
    if [ "$mem" -lt 6291456 ]; then
        log "refusing: require at least 5 GiB disk and 6 GiB MemAvailable" >&2
        return 1
    fi
}
require_resources

# build-slot is optional: use it only when present, else plain cargo.
if command -v build-slot >/dev/null 2>&1; then BUILD_RUN="build-slot"; else BUILD_RUN=""; fi
# Per-worktree target dir: never the shared Rune target from .cargo/local.toml.
export CARGO_TARGET_DIR="$REPO/target"
log "builder: ${BUILD_RUN:-plain cargo} | CARGO_TARGET_DIR=$CARGO_TARGET_DIR"
if [ -n "$BUILD_RUN" ]; then
    $BUILD_RUN cargo build --manifest-path "$REPO/Cargo.toml" --locked -p ente-desktop --profile release-quick
else
    cargo build --manifest-path "$REPO/Cargo.toml" --locked -p ente-desktop --profile release-quick
fi
RQ_BIN="$CARGO_TARGET_DIR/release-quick/ente-desktop"
[ -x "$RQ_BIN" ] || { echo "no binary at $RQ_BIN" >&2; exit 1; }
log "ente-rune release-quick: $(stat -c%s "$RQ_BIN") bytes sha256=$(sha256sum "$RQ_BIN" | awk '{print $1}')"

RELEASE_BIN=""
DISK_KIB=$(disk_available_kib "$REPO")
if [ "$DISK_KIB" -ge 10485760 ]; then
    log "disk >= 10 GiB free: also building fat-LTO release (size only)"
    if [ -n "$BUILD_RUN" ]; then
        $BUILD_RUN cargo build --manifest-path "$REPO/Cargo.toml" --locked -p ente-desktop --profile release
    else
        cargo build --manifest-path "$REPO/Cargo.toml" --locked -p ente-desktop --profile release
    fi
    RELEASE_BIN="$CARGO_TARGET_DIR/release/ente-desktop"
    log "ente-rune release (fat-LTO): $(stat -c%s "$RELEASE_BIN") bytes sha256=$(sha256sum "$RELEASE_BIN" | awk '{print $1}')"
else
    log "disk < 10 GiB free: skipping fat-LTO release build (saying so; no shipping-profile size)"
fi

# --- helpers -----------------------------------------------------------------
free_display() {
    n=97
    while [ -e "/tmp/.X$n-lock" ]; do n=$((n + 1)); done
    echo "$n"
}

# Wait up to 20 min for other agents' compiler builds to finish; always log.
wait_for_quiet() {
    waited=0
    while pgrep -x 'cargo|rustc' >/dev/null; do
        if [ "$waited" -ge 1200 ]; then
            log "builds still active after 20 min; proceeding WITH contention (recorded below)"
            break
        fi
        [ "$waited" -eq 0 ] && log "compiler builds active; waiting up to 20 min for a quiet machine..."
        sleep 15
        waited=$((waited + 15))
    done
    if [ "$waited" -gt 0 ]; then log "waited ${waited}s for quiet"; fi
}

cgroup_of_scope() {
    on_bus systemctl --user show "$1" -p ControlGroup --value 2>/dev/null
}

cpu_usage_usec() {
    # $1 = cgroup path under /sys/fs/cgroup
    awk '$1 == "usage_usec" {print $2}' "/sys/fs/cgroup/$1/cpu.stat"
}

# Reject the run when a required counter read is empty or non-numeric.
# Never substitute zero for a failed read (error is unknown, never zero).
check_uint() {
    case "$2" in
        ''|*[!0-9]*)
            log "run $run $label: unreadable counter $1='$2' — rejecting the row"
            cleanup_processes
            return 1
            ;;
    esac
}

# CLOCK_MONOTONIC is shared with xprobe across processes; wall-clock steps
# cannot shorten the sample. https://docs.python.org/3/library/time.html#time.monotonic_ns
monotonic_ns() { python3 -I -c 'import time; print(time.monotonic_ns())'; }

cgroup_procs() { cat "/sys/fs/cgroup/$1/cgroup.procs"; }
read_app_env() { tr '\0' '\n' < "/proc/$1/environ"; }

check_app_env() {
    local key
    for key in HOME XDG_CONFIG_HOME XDG_DATA_HOME XDG_STATE_HOME XDG_CACHE_HOME XDG_RUNTIME_DIR DISPLAY XAUTHORITY XDG_SESSION_TYPE DBUS_SESSION_BUS_ADDRESS; do
        if ! printf '%s\n' "$APP_ENV" | grep -Fx -- "$key=${!key}" >/dev/null; then
            log "app environment mismatch: $key" >&2; return 1
        fi
    done
}

check_listeners() {
    local listeners
    listeners=$(ss -ltnp) || { log "ss probe failed" >&2; return 1; }
    if printf '%s\n' "$listeners" | awk -v d="$D" '$4 ~ ":"(5900+d)"$" || $4 ~ ":"(6000+d)"$" {found=1} END {exit !found}'; then
        log "TCP listener on our display ports — isolation broken" >&2; return 1
    fi
}

# A completed scope alone is insufficient: helpers can outlive the main app.
validate_window_end() {
    python3 -I "$REPO/bench/process_guard.py" alive "$ROOT_PID" "$SDRUN_IDENTITY" || return 1
    awk -v baseline="$ELAPSED" -v map="$MAP_S" -v elapsed="$OBSERVED_S" -v cpu_elapsed="$ELAPSED_S" -v idle="$IDLE_S" -v interval="$IDLE_INTERVAL_S" \
        'BEGIN {exit !(map >= 0 && map < idle && baseline <= idle-1 && interval >= 1 && elapsed >= idle-1 && elapsed <= idle+1 && cpu_elapsed >= idle-1 && cpu_elapsed <= idle+1)}' || return 1
    [ -n "$WINDOWS" ] || return 1
    printf '%s\n' "$WINDOWS" | awk -v xid="$FIRST_XID" '$1 == xid {found=1} END {exit !found}'
}

# measure LABEL RUN CMD... — one start + IDLE_S window; appends to $RUNS_TSV:
# elapsed_s: launch to CPU endpoint; cpu_total_s: scope lifetime through it.
# cpu_idle_s: baseline-to-end delta over idle_interval_s; observed_s: launch
# to completion of memory/window probes (separate from the CPU endpoint).
# label run map_s elapsed_s rss_mib pss_mib cpu_total_s cpu_idle_s procs windows memcg_mib idle_interval_s observed_s
measure() {
    label="$1"; run="$2"; shift 2
    wait_for_quiet
    require_resources
    log "--- run $run: $label ---"
    log "contention:"; contention
    D=$(free_display)
    # Xserver -auth requires a cookie for local X11 clients; TCP stays disabled.
    # https://xorg.freedesktop.org/archive/X11R7.5/doc/man/man1/Xserver.1.html
    export XAUTHORITY="$WORK/auth-$label-$run"
    touch "$XAUTHORITY"
    chmod 600 "$XAUTHORITY"
    COOKIE=$(mcookie) || return 1
    [[ "$COOKIE" =~ ^[0-9a-fA-F]{32}$ ]] || return 1
    printf 'add :%s MIT-MAGIC-COOKIE-1 %s\n' "$D" "$COOKIE" | xauth -f "$XAUTHORITY" source -
    unset COOKIE
    Xvnc ":$D" -geometry 1280x800 -depth 24 -nolisten tcp -rfbport -1 \
        -rfbunixpath "$WORK/vnc-$label-$run.sock" -SecurityTypes None -auth "$XAUTHORITY" \
        > "$WORK/xvnc-$label-$run.log" 2>&1 &
    XVNC_PID=$!
    XVNC_IDENTITY=$(process_identity "$XVNC_PID") || return 1
    ready=0
    for _ in $(seq 1 50); do
        if DISPLAY=":$D" xdpyinfo >/dev/null 2>&1; then ready=1; break; fi
        sleep 0.2
    done
    if [ "$ready" -ne 1 ]; then
        log "run $run $label: Xvnc never ready"
        cleanup_processes; return 1
    fi
    if ! kill -0 "$XVNC_PID" 2>/dev/null; then
        log "run $run $label: our Xvnc died but :$D answers — another server; refusing to use it"
        XVNC_PID=""; return 1
    fi
    check_listeners || { cleanup_processes; return 1; }
    export DISPLAY=":$D"
    unset WAYLAND_DISPLAY
    export DBUS_SESSION_BUS_ADDRESS=disabled:
    export XDG_SESSION_TYPE=x11
    export HOME="$WORK/home-$label-$run"
    mkdir -p "$HOME"
    chmod 700 "$HOME"
    export XDG_CONFIG_HOME="$HOME/.config"
    export XDG_DATA_HOME="$HOME/.local/share"
    export XDG_STATE_HOME="$HOME/.local/state"
    export XDG_CACHE_HOME="$HOME/.cache"
    export XDG_RUNTIME_DIR="$WORK/runtime-$label-$run"
    mkdir -p -m 700 "$XDG_RUNTIME_DIR"
    if ! python3 -I "$REPO/bench/profile_guard.py" --snapshot "$WORK/profiles-$label-$run.json" \
            "$REAL_XDG_CONFIG_HOME" "$REAL_XDG_DATA_HOME" "$REAL_XDG_STATE_HOME" "$REAL_XDG_CACHE_HOME" 2>"$WORK/profile-$label-$run.err"; then
        log "run $run $label: incomplete pre-launch profile inspection — rejecting the row"
        cleanup_processes; return 1
    fi
    # Open the persistent X connection BEFORE the launch clock starts.
    python3 -I "$REPO/bench/xprobe.py" --ready "$WORK/probe-ready-$label-$run" --timestamp --wait 120 \
        > "$WORK/first-$label-$run.txt" 2>"$WORK/first-$label-$run.err" &
    XPROBE_PID=$!
    XPROBE_IDENTITY=$(process_identity "$XPROBE_PID") || return 1
    for _ in $(seq 1 100); do
        [ -f "$WORK/probe-ready-$label-$run" ] && break
        kill -0 "$XPROBE_PID" 2>/dev/null || { cleanup_processes; return 1; }
        sleep 0.02
    done
    [ -f "$WORK/probe-ready-$label-$run" ] || { cleanup_processes; return 1; }
    touch "$WORK/start-$label-$run.marker"
    SCOPE_UNIT="ente-bench-$label-$run-$$.scope"
    START_NS=$(monotonic_ns)
    # --scope execs the app in the client PID. env -i drops inherited app,
    # loader and desktop overrides; the bus is deliberately disabled.
    # -E NAME= would set an empty value, not unset it. Keep the manager's
    # environment only for systemd-run; supply the app's allowlist via env.
    APP_RUNTIME_DIR="$XDG_RUNTIME_DIR"
    ( export DBUS_SESSION_BUS_ADDRESS="$ORIG_DBUS" XDG_RUNTIME_DIR="$ORIG_XDGR"
      exec systemd-run --user --scope --expand-environment=no --quiet --collect --unit="$SCOPE_UNIT" \
        -- env -i HOME="$HOME" DISPLAY="$DISPLAY" XAUTHORITY="$XAUTHORITY" \
        PATH="$PATH" LANG="${LANG:-C.UTF-8}" XDG_SESSION_TYPE=x11 \
        DBUS_SESSION_BUS_ADDRESS=disabled: \
        XDG_CONFIG_HOME="$XDG_CONFIG_HOME" XDG_DATA_HOME="$XDG_DATA_HOME" \
        XDG_STATE_HOME="$XDG_STATE_HOME" XDG_CACHE_HOME="$XDG_CACHE_HOME" \
        XDG_RUNTIME_DIR="$APP_RUNTIME_DIR" "$@" > "$WORK/app-$label-$run.log" 2>&1 ) &
    SDRUN_PID=$!
    SDRUN_IDENTITY=$(process_identity "$SDRUN_PID") || return 1
    CGPATH=""
    if kill -0 "$SDRUN_PID" 2>/dev/null; then
        for _ in $(seq 1 50); do
            CGPATH=$(cgroup_of_scope "$SCOPE_UNIT")
            [ -n "$CGPATH" ] && [ -f "/sys/fs/cgroup/$CGPATH/cgroup.procs" ] && break
            sleep 0.1
        done
    fi
    if [ -z "$CGPATH" ]; then
        log "run $run $label: no scope cgroup (scope failed or never appeared) — failing the row; no direct-launch fallback"
        cleanup_processes; return 1
    fi
    APP_PIDS=$(cgroup_procs "$CGPATH") || { cleanup_processes; return 1; }
    ROOT_PID="$SDRUN_PID"
    if ! printf '%s\n' "$APP_PIDS" | grep -Fx -- "$ROOT_PID" >/dev/null; then
        log "run $run $label: launcher missing from scope — rejecting"
        cleanup_processes; return 1
    fi
    # Collect the concurrent window observation. WINDOW_NS is stamped the
    # moment the probe reports, so scope discovery above never inflates it.
    if wait "$XPROBE_PID" 2>/dev/null; then
        FIRST=$(cat "$WORK/first-$label-$run.txt")
        XPROBE_PID=""
    else
        XRC=$?
        XPROBE_PID=""
        cleanup_processes
        if [ "$XRC" -eq 1 ]; then
            log "run $run $label: NO WINDOW within 120 s"
        else
            log "run $run $label: window probe failed rc=$XRC — rejecting, not recording zero windows"
        fi
        return 1
    fi
    WINDOW_NS=${FIRST%% *}
    FIRST=${FIRST#* }
    MAP_S=$(awk "BEGIN {printf \"%.9f\", ($WINDOW_NS - $START_NS) / 1000000000}")
    FIRST_XID=${FIRST%% *}
    if ! kill -0 "$ROOT_PID" 2>/dev/null; then
        log "run $run $label: app died before its first window settled"
        cleanup_processes; return 1
    fi
    APP_ENV=$(read_app_env "$ROOT_PID" 2>/dev/null) || APP_ENV=""
    if [ -n "$APP_ENV" ]; then
        check_app_env || { cleanup_processes; return 1; }
    else
        log "live environ unreadable — using filesystem proof"
    fi
    UW=$(cpu_usage_usec "$CGPATH")
    check_uint "cpu-baseline" "$UW" || return 1
    NOW_NS=$(monotonic_ns)
    ELAPSED=$(awk "BEGIN {printf \"%.3f\", ($NOW_NS - $START_NS) / 1000000000}")
    BASELINE_NS=$NOW_NS
    REM=$(awk "BEGIN {d = $IDLE_S - $ELAPSED; printf \"%.3f\", (d > 0 ? d : 0)}")
    sleep "$REM"
    # The CPU interval ends here: read the lifetime counter before any
    # diagnostic work (screenshot, memory scan), whose own CPU must not
    # leak into cpu_total_s / cpu_idle_s.
    UE=$(cpu_usage_usec "$CGPATH")
    check_uint "cpu-final" "$UE" || return 1
    END_NS=$(monotonic_ns)
    ELAPSED_S=$(awk "BEGIN {printf \"%.9f\", ($END_NS - $START_NS) / 1000000000}")
    IDLE_INTERVAL_S=$(awk "BEGIN {printf \"%.9f\", ($END_NS - $BASELINE_NS) / 1000000000}")
    if ! on_bus systemctl --user is-active "$SCOPE_UNIT" >/dev/null 2>&1; then
        log "run $run $label: app scope exited during the window — rejecting zero sample"
        cleanup_processes; return 1
    fi
    SNAP=$(python3 -I "$REPO/bench/proctree.py" --cgroup "/sys/fs/cgroup/$CGPATH" 2>"$WORK/proctree-$label-$run.err") || {
        log "run $run $label: incomplete memory sample — rejecting"
        cleanup_processes; return 1
    }
    # CPU comes ONLY from the scope's cpu.stat lifetime counter.
    MEMCG_BYTES=$(cat "/sys/fs/cgroup/$CGPATH/memory.current" 2>/dev/null || true)
    check_uint "memory.current" "$MEMCG_BYTES" || return 1
    MEMCG_KIB=$(awk "BEGIN {printf \"%d\", $MEMCG_BYTES / 1024}")
    CPU_TOTAL_S=$(awk "BEGIN {printf \"%.6f\", $UE / 1000000}")
    CPU_IDLE_S=$(awk "BEGIN {printf \"%.6f\", ($UE - $UW) / 1000000}")
    echo "$SNAP" > "$WORK/tree-$label-$run.txt"
    TOTAL=$(echo "$SNAP" | awk '$1 == "TOTAL"')
    RSS_KIB=$(echo "$TOTAL" | awk '{print $2}')
    PSS_KIB=$(echo "$TOTAL" | awk '{print $3}')
    PROCS=$(echo "$TOTAL" | awk '{print $4}')
    if [ "$PROCS" = "0" ] || [ -z "$PROCS" ]; then
        log "run $run $label: zero processes at end — rejecting zero sample"
        cleanup_processes; return 1
    fi
    case "$RSS_KIB $PSS_KIB" in
        *"NA"*) log "run $run $label: unavailable memory sample — rejecting"; cleanup_processes; return 1 ;;
    esac
    RSS_MIB=$(awk "BEGIN {printf \"%.1f\", $RSS_KIB / 1024}")
    PSS_MIB=$(awk "BEGIN {printf \"%.1f\", $PSS_KIB / 1024}")
    MEMCG_MIB=$(awk "BEGIN {printf \"%.1f\", $MEMCG_KIB / 1024}")
    if ! WINDOWS=$(python3 -I "$REPO/bench/xprobe.py" 2>"$WORK/windows-$label-$run.err"); then
        log "run $run $label: window probe failed — rejecting"
        cleanup_processes; return 1
    fi
    OBSERVED_NS=$(monotonic_ns)
    OBSERVED_S=$(awk "BEGIN {printf \"%.9f\", ($OBSERVED_NS - $START_NS) / 1000000000}")
    validate_window_end || { log "invalid end-of-window sample — rejecting"; cleanup_processes; return 1; }
    import -window root "$WORK/shot-$label-$run.png" 2>/dev/null || true
    # Stop the scope before inspecting profiles, so shutdown writes are covered.
    cleanup_processes
    if ! python3 -I "$REPO/bench/profile_guard.py" --baseline "$WORK/profiles-$label-$run.json" \
            "$WORK/start-$label-$run.marker" \
            "$HOME" "$XDG_RUNTIME_DIR" -- "$REAL_XDG_CONFIG_HOME" "$REAL_XDG_DATA_HOME" "$REAL_XDG_STATE_HOME" "$REAL_XDG_CACHE_HOME" 2>"$WORK/profile-$label-$run.err"; then
        log "run $run $label: profile guard failed — rejecting the row"
        return 1
    fi
    NWINDOWS=$(printf '%s\n' "$WINDOWS" | grep -c . || true)
    log "run $run $label: map_s=$MAP_S elapsed_s=$ELAPSED_S observed_s=$OBSERVED_S rss_mib=$RSS_MIB pss_mib=$PSS_MIB cpu_total_s=$CPU_TOTAL_S cpu_idle_s=$CPU_IDLE_S idle_interval_s=$IDLE_INTERVAL_S procs=$PROCS windows=$NWINDOWS memcg_mib=$MEMCG_MIB first='$FIRST'"
    printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n' \
        "$label" "$run" "$MAP_S" "$ELAPSED_S" "$RSS_MIB" "$PSS_MIB" "$CPU_TOTAL_S" "$CPU_IDLE_S" "$PROCS" "$NWINDOWS" "$MEMCG_MIB" "$IDLE_INTERVAL_S" "$OBSERVED_S" >> "$RUNS_TSV"
    if [ "$KEEP" -eq 1 ]; then
        log "run $run $label home contents (isolation evidence):"
        find "$HOME" -maxdepth 3 > "$WORK/home-$label-$run.txt"
        head -n 20 "$WORK/home-$label-$run.txt"
    fi
    rm -rf "$HOME" "$XDG_RUNTIME_DIR"
    return 0
}

summary() {
    # $1 = label, $2 = column (3..11): median + range over runs.tsv.
    awk -F '\t' -v label="$1" -v col="$2" '$1 == label {print $col}' "$RUNS_TSV" | sort -n | awk '
        {a[NR] = $1} END {
            if (NR == 0) {print "n=0"; exit}
            med = (NR % 2) ? a[(NR + 1) / 2] : (a[NR / 2] + a[NR / 2 + 1]) / 2
            printf "n=%d median=%s range=%s..%s\n", NR, med, a[1], a[NR]
        }'
}

# One attempt per sample: any failure aborts that app's row with a clear
# message and a non-zero exit. No retries, no partial tables.
i=1
while [ "$i" -le "$RUNS" ]; do measure electron "$i" "$APPIMAGE"; i=$((i + 1)); done
i=1
while [ "$i" -le "$RUNS" ]; do measure rune "$i" "$RQ_BIN"; i=$((i + 1)); done

log "=== summary (median, range) ==="
for m in electron rune; do
    log "[$m] map_s: $(summary "$m" 3) | elapsed_s: $(summary "$m" 4) | rss_mib: $(summary "$m" 5) | pss_mib: $(summary "$m" 6) | cpu_total_s: $(summary "$m" 7) | cpu_idle_s: $(summary "$m" 8) | procs: $(summary "$m" 9) | windows: $(summary "$m" 10) | memcg_mib: $(summary "$m" 11) | idle_interval_s: $(summary "$m" 12) | observed_s: $(summary "$m" 13)"
done
log "sizes_mib: electron_installer=$(awk "BEGIN {printf \"%.1f\", $APP_SIZE / 1048576}") rune_release_quick=$(awk "BEGIN {printf \"%.1f\", $(stat -c%s "$RQ_BIN") / 1048576}")"
[ -n "$RELEASE_BIN" ] && log "sizes_mib: rune_release_fatlto=$(awk "BEGIN {printf \"%.1f\", $(stat -c%s "$RELEASE_BIN") / 1048576}")" || true
[ "$KEEP" -eq 0 ] || log "per-process breakdowns: $WORK/tree-<label>-<run>.txt; screenshots: $WORK/shot-<label>-<run>.png"
log "raw runs table:"; cat "$RUNS_TSV"
for m in electron rune; do
    n=$(awk -F '\t' -v label="$m" '$1 == label' "$RUNS_TSV" | wc -l)
    [ "$n" -eq "$RUNS" ] || { log "expected $RUNS rows for $m, got $n"; exit 1; }
done
