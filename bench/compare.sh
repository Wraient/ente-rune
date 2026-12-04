#!/usr/bin/env bash
# bench/compare.sh — reproducible first-screen comparison:
#   official Ente Photos Desktop v2.0.0 (AppImage) vs this repo's ente-desktop.
#
# What it measures, per app, at the unauthenticated first screen on one machine:
#   start to first window (s, warm page cache; cold is a separate best-effort
#   probe), RSS/PSS summed over the whole cgroup at the end of a true 60 s
#   window (MiB), cumulative CPU since process start (s, cgroup cpu.stat
#   lifetime counter, includes startup) AND idle CPU after the first window
#   (s), on-disk/installer size (MiB). 3 warm runs each; median and range.
#
# Method: a private Xvnc headless display per run (never the user's screen;
# RFB TCP disabled, X11 TCP disabled, Unix socket only) with isolated
# HOME/XDG_*/XDG_RUNTIME_DIR per run (the Electron app never touches the
# real profile; everything it launches is killed afterwards). Each app runs
# in its own systemd user scope so cpu.stat/memory count the whole tree
# including exited children, and stopping the scope reaps orphans.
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
# removed (it holds only logs/screenshots/trees already printed); --keep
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

REPO="$(cd "$(dirname "$0")/.." && pwd)"
APP_URL="https://github.com/ente/photos-desktop/releases/download/v2.0.0/ente-2.0.0-x86_64.AppImage"
APP_SHA512_B64="232JDuPN6syMDPctKLQBSQiOoFr3IYJEGUNju47awKtEN41eMZikf6/cjkNExwBb+qs2bkKisM9oK2QaKILzVw=="
APP_SIZE=185427880
CACHE_DIR="${XDG_CACHE_HOME:-$HOME/.cache}/ente-bench"
APPIMAGE="$CACHE_DIR/ente-2.0.0-x86_64.AppImage"
WORK="$(mktemp -d "${TMPDIR:-/tmp}/ente-compare.XXXXXX")"
chmod 700 "$WORK"
RUNS_TSV="$WORK/runs.tsv"
: > "$RUNS_TSV"
FAILED_RUNS=0
XVNC_PID=""
SCOPE_UNIT=""
APP_PIDS=""
SDRUN_PID=""
XPROBE_PID=""
# The user bus address before per-run isolation rewrites it; every
# systemctl/systemd-run call goes through on_bus so it still reaches the
# user manager after XDG_RUNTIME_DIR/DBUS_* are redirected for the app.
ORIG_DBUS="${DBUS_SESSION_BUS_ADDRESS:-}"
ORIG_XDGR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"
on_bus() {
    DBUS_SESSION_BUS_ADDRESS="$ORIG_DBUS" XDG_RUNTIME_DIR="$ORIG_XDGR" "$@"
}

log() { printf '%s\n' "$*"; }
need() { command -v "$1" >/dev/null || { echo "missing: $1" >&2; exit 1; }; }
for c in Xvnc xdpyinfo python3 curl sha512sum stat awk sort import getconf date ss systemctl systemd-run; do need "$c"; done

CLK_TCK=$(getconf CLK_TCK)
CPU_MODEL=$(grep -m1 'model name' /proc/cpuinfo | cut -d: -f2 | xargs)
MEM_KB=$(awk '/^MemTotal:/ {print $2}' /proc/meminfo)
KERNEL=$(uname -r)
log "machine: $CPU_MODEL | mem_kib=$MEM_KB | kernel=$KERNEL"
log "workdir: $WORK (owner-only mktemp; removed on success unless --keep)"

cleanup_processes() {
    if [ -n "$SCOPE_UNIT" ]; then
        on_bus systemctl --user stop "$SCOPE_UNIT" >/dev/null 2>&1 || true
        SCOPE_UNIT=""
    fi
    if [ -n "$SDRUN_PID" ]; then
        kill "$SDRUN_PID" >/dev/null 2>&1 || true
        wait "$SDRUN_PID" 2>/dev/null || true
        SDRUN_PID=""
    fi
    if [ -n "$XPROBE_PID" ]; then
        kill "$XPROBE_PID" >/dev/null 2>&1 || true
        wait "$XPROBE_PID" 2>/dev/null || true
        XPROBE_PID=""
    fi
    if [ -n "$APP_PIDS" ]; then
        # shellcheck disable=SC2086
        kill -TERM $APP_PIDS >/dev/null 2>&1 || true
        sleep 2
        # shellcheck disable=SC2086
        kill -KILL $APP_PIDS >/dev/null 2>&1 || true
        APP_PIDS=""
    fi
    if [ -n "$XVNC_PID" ]; then
        kill "$XVNC_PID" >/dev/null 2>&1 || true
        wait "$XVNC_PID" 2>/dev/null || true
        XVNC_PID=""
    fi
}

on_exit() {
    rc=$?
    cleanup_processes
    if [ "$rc" -ne 0 ]; then
        log "FAILED (exit $rc); kept workdir for diagnosis: $WORK"
    elif [ "$KEEP" -eq 1 ]; then
        log "kept workdir (--keep): $WORK"
    else
        rm -rf "$WORK"
        log "removed workdir $WORK"
    fi
    exit "$rc"
}
trap on_exit EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# --- provenance ---------------------------------------------------------------
HEAD_REV=$(git -C "$REPO" rev-parse HEAD)
DIRTY=$(git -C "$REPO" status --porcelain | head -n 5)
log "repo HEAD: $HEAD_REV"
if [ -z "$DIRTY" ]; then log "repo dirty: no"; else log "repo dirty: yes:"; log "$DIRTY"; fi

# --- official AppImage (stable cache, re-verified on reuse) -------------------
mkdir -p "$CACHE_DIR"
chmod 700 "$CACHE_DIR"
echo "$APP_SHA512_B64" | base64 -d > "$WORK/expected.sha512raw"
EXPECTED=$(od -A n -t x1 "$WORK/expected.sha512raw" | tr -d ' \n')
verify_appimage() {
    [ -f "$APPIMAGE" ] || return 1
    [ "$(stat -c%s "$APPIMAGE")" = "$APP_SIZE" ] || return 1
    [ "$(sha512sum "$APPIMAGE" | awk '{print $1}')" = "$EXPECTED" ] || return 1
}
if verify_appimage; then
    log "electron: cached $APPIMAGE (size + sha512 re-verified, no download)"
else
    log "downloading $APP_URL"
    DL="$CACHE_DIR.dl.$$"
    curl -fL -o "$DL" "$APP_URL"
    mv "$DL" "$APPIMAGE"
    verify_appimage || { echo "downloaded AppImage failed verification" >&2; exit 1; }
fi
chmod +x "$APPIMAGE"
log "electron: $APP_URL"
log "electron: size_bytes=$APP_SIZE sha512=$(sha512sum "$APPIMAGE" | awk '{print $1}')"

# --- ente-desktop builds ------------------------------------------------------
contention() { pgrep -af 'cargo|rustc|cc|ld' || true; uptime; }
log "contention before build:"; contention

if [ "$(df --output=avail -k ~ | tail -1)" -lt 6291456 ]; then
    echo "refusing to build: less than 6 GiB free under ~" >&2; exit 1
fi

# build-slot is optional: use it only when present, else plain cargo.
if command -v build-slot >/dev/null 2>&1; then BUILD_RUN="build-slot"; else BUILD_RUN=""; fi
# Per-worktree target dir: never the shared Rune target from .cargo/local.toml.
export CARGO_TARGET_DIR="$REPO/target"
log "builder: ${BUILD_RUN:-plain cargo} | CARGO_TARGET_DIR=$CARGO_TARGET_DIR"
if [ -n "$BUILD_RUN" ]; then
    $BUILD_RUN cargo build --locked -p ente-desktop --profile release-quick
else
    cargo build --locked -p ente-desktop --profile release-quick
fi
RQ_BIN="$CARGO_TARGET_DIR/release-quick/ente-desktop"
[ -x "$RQ_BIN" ] || { echo "no binary at $RQ_BIN" >&2; exit 1; }
log "ente-rune release-quick: $(stat -c%s "$RQ_BIN") bytes sha256=$(sha256sum "$RQ_BIN" | awk '{print $1}')"

RELEASE_BIN=""
if [ "$(df --output=avail -k ~ | tail -1)" -ge 10485760 ]; then
    log "disk >= 10 GiB free: also building fat-LTO release (size only)"
    if [ -n "$BUILD_RUN" ]; then
        $BUILD_RUN cargo build --locked -p ente-desktop --profile release
    else
        cargo build --locked -p ente-desktop --profile release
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
    while pgrep -f '[c]argo|[r]ustc' >/dev/null; do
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
            FAILED_RUNS=$((FAILED_RUNS + 1))
            return 1
            ;;
    esac
}

drop_page_cache() {
    # Best-effort cold start: discard clean file pages we own (no sudo).
    python3 - "$@" <<'EOF'
import os, sys
for f in sys.argv[1:]:
    try:
        fd = os.open(f, os.O_RDONLY)
        try:
            os.posix_fadvise(fd, 0, 0, os.POSIX_FADV_DONTNEED)
        finally:
            os.close(fd)
        print(f"evicted (best effort): {f}")
    except OSError as e:
        print(f"evict failed, cold-cache not measurable for: {f}: {e}")
EOF
}

# measure LABEL RUN CMD... — one start + IDLE_S window; appends to $RUNS_TSV:
# label run cold_s elapsed_s rss_mib pss_mib cpu_total_s cpu_idle_s procs windows memcg_mib
measure() {
    label="$1"; run="$2"; shift 2
    wait_for_quiet
    log "--- run $run: $label ---"
    log "contention:"; contention
    D=$(free_display)
    Xvnc ":$D" -geometry 1280x800 -depth 24 -nolisten tcp -rfbport -1 \
        -rfbunixpath "$WORK/vnc-$label-$run.sock" -SecurityTypes None \
        > "$WORK/xvnc-$label-$run.log" 2>&1 &
    XVNC_PID=$!
    ready=0
    for _ in $(seq 1 50); do
        if DISPLAY=":$D" xdpyinfo >/dev/null 2>&1; then ready=1; break; fi
        sleep 0.2
    done
    if [ "$ready" -ne 1 ]; then
        log "run $run $label: Xvnc never ready (see $WORK/xvnc-$label-$run.log)"
        cleanup_processes; FAILED_RUNS=$((FAILED_RUNS + 1)); return 1
    fi
    if ! kill -0 "$XVNC_PID" 2>/dev/null; then
        log "run $run $label: our Xvnc died but :$D answers — another server; refusing to use it"
        XVNC_PID=""; FAILED_RUNS=$((FAILED_RUNS + 1)); return 1
    fi
    log "ss evidence (must show no TCP listener for this Xvnc/D):"
    ss -ltnp 2>/dev/null | grep -E ":(59[0-9][0-9]|60[0-9][0-9])" || log "(no 59xx/60xx TCP listeners at all)"
    if ss -ltnp 2>/dev/null | awk -v d="$D" '$4 ~ ":"(5900+d)"$" || $4 ~ ":"(6000+d)"$" {found=1} END {exit !found}'; then
        log "run $run $label: TCP listener on our display ports — isolation broken"
        cleanup_processes; FAILED_RUNS=$((FAILED_RUNS + 1)); return 1
    fi
    export DISPLAY=":$D"
    unset WAYLAND_DISPLAY
    unset DBUS_SESSION_BUS_ADDRESS
    export HOME="$WORK/home-$label-$run"
    mkdir -p "$HOME"
    chmod 700 "$HOME"
    export XDG_CONFIG_HOME="$HOME/.config"
    export XDG_DATA_HOME="$HOME/.local/share"
    export XDG_STATE_HOME="$HOME/.local/state"
    export XDG_CACHE_HOME="$HOME/.cache"
    export XDG_RUNTIME_DIR="$WORK/runtime-$label-$run"
    mkdir -p -m 700 "$XDG_RUNTIME_DIR"
    export XAUTHORITY="$HOME/.Xauthority"
    START_NS=$(date +%s%N)
    SCOPE_UNIT="ente-bench-$label-$run-$$.scope"
    USE_CGROUP=1
    # --scope waits for the app to exit, so it runs in the background; the
    # app's environment comes from --setenv (an empty value unsets the
    # variable for the child); systemd-run itself still runs on_bus.
    on_bus systemd-run --user --scope --quiet --collect --unit="$SCOPE_UNIT" \
            -E DISPLAY="$DISPLAY" \
            -E HOME="$HOME" \
            -E XDG_CONFIG_HOME="$XDG_CONFIG_HOME" \
            -E XDG_DATA_HOME="$XDG_DATA_HOME" \
            -E XDG_STATE_HOME="$XDG_STATE_HOME" \
            -E XDG_CACHE_HOME="$XDG_CACHE_HOME" \
            -E XDG_RUNTIME_DIR="$XDG_RUNTIME_DIR" \
            -E XAUTHORITY="$XAUTHORITY" \
            -E DBUS_SESSION_BUS_ADDRESS= \
            -E WAYLAND_DISPLAY= \
            -- "$@" > "$WORK/app-$label-$run.log" 2>&1 &
    SDRUN_PID=$!
    # Window observation starts concurrently with launch on its own
    # persistent X connection: START_NS to first-window detection contains
    # no scope-setup waits. Scope discovery and env validation below run in
    # parallel with the probe and never sit on the measured path.
    python3 "$REPO/bench/xprobe.py" --wait 120 \
        > "$WORK/first-$label-$run.txt" 2>"$WORK/first-$label-$run.err" &
    XPROBE_PID=$!
    CGPATH=""
    if kill -0 "$SDRUN_PID" 2>/dev/null; then
        for _ in $(seq 1 50); do
            CGPATH=$(cgroup_of_scope "$SCOPE_UNIT")
            [ -n "$CGPATH" ] && [ -f "/sys/fs/cgroup/$CGPATH/cgroup.procs" ] && break
            sleep 0.1
        done
    fi
    if [ -z "$CGPATH" ]; then
        log "run $run $label: no scope cgroup; falling back to direct launch"
        if [ -n "$SDRUN_PID" ]; then
            kill "$SDRUN_PID" 2>/dev/null || true
            wait "$SDRUN_PID" 2>/dev/null || true
            SDRUN_PID=""
        fi
        USE_CGROUP=0
        SCOPE_UNIT=""
        CGPATH=""
    fi
    if [ "$USE_CGROUP" -eq 0 ]; then
        "$@" > "$WORK/app-$label-$run.log" 2>&1 &
        APP_PIDS="$!"
    else
        APP_PIDS="$(cat "/sys/fs/cgroup/$CGPATH/cgroup.procs" 2>/dev/null | tr '\n' ' ')"
    fi
    ROOT_PID="$(echo "$APP_PIDS" | awk '{print $1}')"
    if [ -z "$ROOT_PID" ] || ! kill -0 "$ROOT_PID" 2>/dev/null; then
        log "run $run $label: app exited immediately (see $WORK/app-$label-$run.log)"
        cleanup_processes; FAILED_RUNS=$((FAILED_RUNS + 1)); return 1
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
            log "run $run $label: NO WINDOW within 120 s (see $WORK/app-$label-$run.log)"
        else
            log "run $run $label: window probe failed rc=$XRC (see $WORK/first-$label-$run.err) — rejecting, not recording zero windows"
        fi
        FAILED_RUNS=$((FAILED_RUNS + 1)); return 1
    fi
    WINDOW_NS=$(date +%s%N)
    COLD_S=$(awk "BEGIN {printf \"%.1f\", ($WINDOW_NS - $START_NS) / 1000000000}")
    if ! kill -0 "$ROOT_PID" 2>/dev/null; then
        log "run $run $label: app died before its first window settled"
        cleanup_processes; FAILED_RUNS=$((FAILED_RUNS + 1)); return 1
    fi
    # Strong isolation assertion: the live app's own environment must point
    # inside the run dir, and it must not see the real session bus.
    APP_ENV="$(tr '\0' '\n' < "/proc/$ROOT_PID/environ" 2>/dev/null || true)"
    case "$APP_ENV" in
        *"HOME=$HOME"*) ;;
        *) log "run $run $label: app HOME not inside run dir"; cleanup_processes; FAILED_RUNS=$((FAILED_RUNS + 1)); return 1 ;;
    esac
    case "$APP_ENV" in
        *"XDG_CONFIG_HOME=$XDG_CONFIG_HOME"*) ;;
        *) log "run $run $label: app XDG_CONFIG_HOME not inside run dir"; cleanup_processes; FAILED_RUNS=$((FAILED_RUNS + 1)); return 1 ;;
    esac
    DBUS_LINE="$(printf '%s\n' "$APP_ENV" | grep '^DBUS_SESSION_BUS_ADDRESS=' || true)"
    if [ -n "$DBUS_LINE" ] && [ "$DBUS_LINE" != "DBUS_SESSION_BUS_ADDRESS=" ]; then
        log "run $run $label: app sees a session bus ($DBUS_LINE)"
        cleanup_processes; FAILED_RUNS=$((FAILED_RUNS + 1)); return 1
    fi
    if [ "$USE_CGROUP" -eq 1 ]; then
        UW=$(cpu_usage_usec "$CGPATH")
        check_uint "cpu-baseline" "$UW" || return 1
        CPU0_J=0
    else
        CPU0_J=$(python3 "$REPO/bench/proctree.py" "$ROOT_PID" 2>/dev/null | awk '$1 == "TOTAL" {print $4}')
        check_uint "cpu-baseline" "$CPU0_J" || return 1
    fi
    NOW_NS=$(date +%s%N)
    ELAPSED=$(awk "BEGIN {printf \"%.3f\", ($NOW_NS - $START_NS) / 1000000000}")
    REM=$(awk "BEGIN {d = $IDLE_S - $ELAPSED; printf \"%.3f\", (d > 0 ? d : 0)}")
    if [ "$USE_CGROUP" -eq 0 ]; then
        python3 "$REPO/bench/proctree.py" --follow "$REM" --interval 1.0 "$ROOT_PID" \
            > "$WORK/follow-$label-$run.txt" 2>"$WORK/follow-$label-$run.err" &
        FOLLOW_PID=$!
    fi
    sleep "$REM"
    if [ "$USE_CGROUP" -eq 0 ]; then
        FOLLOW_RC=0
        wait "$FOLLOW_PID" 2>/dev/null || FOLLOW_RC=$?
        if [ "$FOLLOW_RC" -ne 0 ]; then
            log "run $run $label: follow sampler failed rc=$FOLLOW_RC (see $WORK/follow-$label-$run.err) — rejecting the row"
            cleanup_processes; FAILED_RUNS=$((FAILED_RUNS + 1)); return 1
        fi
    fi
    END_NS=$(date +%s%N)
    ELAPSED_S=$(awk "BEGIN {printf \"%.1f\", ($END_NS - $START_NS) / 1000000000}")
    import -window root "$WORK/shot-$label-$run.png" 2>/dev/null || true
    if [ "$USE_CGROUP" -eq 1 ]; then
        if ! on_bus systemctl --user is-active "$SCOPE_UNIT" >/dev/null 2>&1; then
            log "run $run $label: app scope exited during the window — rejecting zero sample"
            cleanup_processes; FAILED_RUNS=$((FAILED_RUNS + 1)); return 1
        fi
        SNAP=$(python3 "$REPO/bench/proctree.py" --cgroup "/sys/fs/cgroup/$CGPATH" 2>"$WORK/proctree-$label-$run.err") || {
            log "run $run $label: incomplete memory sample (see $WORK/proctree-$label-$run.err) — rejecting"
            cleanup_processes; FAILED_RUNS=$((FAILED_RUNS + 1)); return 1
        }
        UE=$(cpu_usage_usec "$CGPATH")
        check_uint "cpu-final" "$UE" || return 1
        MEMCG_BYTES=$(cat "/sys/fs/cgroup/$CGPATH/memory.current" 2>/dev/null || true)
        check_uint "memory.current" "$MEMCG_BYTES" || return 1
        MEMCG_KIB=$(awk "BEGIN {printf \"%d\", $MEMCG_BYTES / 1024}")
        CPU_TOTAL_S=$(awk "BEGIN {printf \"%.1f\", $UE / 1000000}")
        CPU_IDLE_S=$(awk "BEGIN {printf \"%.1f\", ($UE - $UW) / 1000000}")
    else
        SNAP=$(cat "$WORK/follow-$label-$run.txt" 2>/dev/null) || SNAP=""
        [ -n "$SNAP" ] || {
            log "run $run $label: follow sampler produced nothing — rejecting"
            cleanup_processes; FAILED_RUNS=$((FAILED_RUNS + 1)); return 1
        }
        MEMCG_KIB=0
        TOTAL_J=$(echo "$SNAP" | awk '$1 == "TOTAL" {print $4}')
        check_uint "cpu-follow-total" "$TOTAL_J" || return 1
        CPU_TOTAL_S=$(awk "BEGIN {printf \"%.1f\", $TOTAL_J / $CLK_TCK}")
        CPU_IDLE_S=$(awk "BEGIN {printf \"%.1f\", ($TOTAL_J - $CPU0_J) / $CLK_TCK}")
    fi
    echo "$SNAP" > "$WORK/tree-$label-$run.txt"
    TOTAL=$(echo "$SNAP" | awk '$1 == "TOTAL"')
    RSS_KIB=$(echo "$TOTAL" | awk '{print $2}')
    PSS_KIB=$(echo "$TOTAL" | awk '{print $3}')
    PROCS=$(echo "$TOTAL" | awk '{print $5}')
    if [ "$PROCS" = "0" ] || [ -z "$PROCS" ]; then
        log "run $run $label: zero processes at end — rejecting zero sample"
        cleanup_processes; FAILED_RUNS=$((FAILED_RUNS + 1)); return 1
    fi
    case "$RSS_KIB $PSS_KIB" in
        *"NA"*) log "run $run $label: unavailable memory sample — rejecting"; cleanup_processes; FAILED_RUNS=$((FAILED_RUNS + 1)); return 1 ;;
    esac
    RSS_MIB=$(awk "BEGIN {printf \"%.1f\", $RSS_KIB / 1024}")
    PSS_MIB=$(awk "BEGIN {printf \"%.1f\", $PSS_KIB / 1024}")
    MEMCG_MIB=$(awk "BEGIN {printf \"%.1f\", $MEMCG_KIB / 1024}")
    WINDOWS=""
    WOK=0
    for _ in 1 2 3; do
        if WINDOWS=$(python3 "$REPO/bench/xprobe.py" 2>/dev/null); then WOK=1; break; fi
        sleep 0.5
    done
    if [ "$WOK" -ne 1 ]; then
        log "run $run $label: window probe failed (no successful snapshot) — rejecting, not recording zero windows"
        cleanup_processes; FAILED_RUNS=$((FAILED_RUNS + 1)); return 1
    fi
    NWINDOWS=$(printf '%s\n' "$WINDOWS" | grep -c . || true)
    log "run $run $label: cold_s=$COLD_S elapsed_s=$ELAPSED_S rss_mib=$RSS_MIB pss_mib=$PSS_MIB cpu_total_s=$CPU_TOTAL_S cpu_idle_s=$CPU_IDLE_S procs=$PROCS windows=$NWINDOWS memcg_mib=$MEMCG_MIB first='$FIRST'"
    printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n' \
        "$label" "$run" "$COLD_S" "$ELAPSED_S" "$RSS_MIB" "$PSS_MIB" "$CPU_TOTAL_S" "$CPU_IDLE_S" "$PROCS" "$NWINDOWS" "$MEMCG_MIB" >> "$RUNS_TSV"
    log "run $run $label home contents (isolation evidence):"
    find "$HOME" -maxdepth 3 | head -n 20
    cleanup_processes
    rm -rf "$HOME" "$XDG_RUNTIME_DIR"
    return 0
}

# cold LABEL CMD... — one best-effort cold start after page-cache eviction.
cold_probe() {
    label="$1"; shift
    wait_for_quiet
    log "--- cold probe: $label (fadvise-evicted, best effort) ---"
    drop_page_cache "$@"
    D=$(free_display)
    Xvnc ":$D" -geometry 1280x800 -depth 24 -nolisten tcp -rfbport -1 \
        -rfbunixpath "$WORK/vnc-cold-$label.sock" -SecurityTypes None \
        > "$WORK/xvnc-cold-$label.log" 2>&1 &
    XVNC_PID=$!
    ready=0
    for _ in $(seq 1 50); do
        if DISPLAY=":$D" xdpyinfo >/dev/null 2>&1; then ready=1; break; fi
        sleep 0.2
    done
    if [ "$ready" -ne 1 ] || ! kill -0 "$XVNC_PID" 2>/dev/null; then
        log "cold probe $label: Xvnc not ready; skipping (cold-cache not measured for $label)"
        cleanup_processes; return 0
    fi
    export DISPLAY=":$D"
    unset WAYLAND_DISPLAY
    unset DBUS_SESSION_BUS_ADDRESS
    export HOME="$WORK/home-cold-$label"
    mkdir -p "$HOME"; chmod 700 "$HOME"
    export XDG_CONFIG_HOME="$HOME/.config" XDG_DATA_HOME="$HOME/.local/share"
    export XDG_STATE_HOME="$HOME/.local/state" XDG_CACHE_HOME="$HOME/.cache"
    export XDG_RUNTIME_DIR="$WORK/runtime-cold-$label"; mkdir -p -m 700 "$XDG_RUNTIME_DIR"
    START_NS=$(date +%s%N)
    "$@" > "$WORK/app-cold-$label.log" 2>&1 &
    APP_PIDS="$!"
    if FIRST=$(python3 "$REPO/bench/xprobe.py" --wait 120); then
        WINDOW_NS=$(date +%s%N)
        COLD_S=$(awk "BEGIN {printf \"%.1f\", ($WINDOW_NS - $START_NS) / 1000000000}")
        log "cold probe $label: cold_s=$COLD_S first='$FIRST' (fadvise-evicted, best effort; deps may still be cached)"
    else
        log "cold probe $label: NO WINDOW within 120 s"
    fi
    cleanup_processes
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

cold_probe electron "$APPIMAGE"
cold_probe rune "$RQ_BIN"

# run_label LABEL BINARY — RUNS successful runs, retrying transient failures
# up to 3 attempts per run slot. A slot that never succeeds fails the whole
# harness immediately: partial tables are never reported as results.
run_label() {
    label="$1"; bin="$2"
    i=1
    while [ "$i" -le "$RUNS" ]; do
        attempt=1
        while true; do
            if measure "$label" "$i" "$bin"; then break; fi
            attempt=$((attempt + 1))
            if [ "$attempt" -gt 3 ]; then
                log "run $i $label failed 3 times; failing the harness (no partial results)"
                exit 1
            fi
            log "run $i $label failed; retrying (attempt $attempt/3)"
        done
        i=$((i + 1))
    done
}
run_label electron "$APPIMAGE"
run_label rune "$RQ_BIN"

log "=== summary (median, range) ==="
for m in electron rune; do
    log "[$m] cold_s: $(summary "$m" 3) | elapsed_s: $(summary "$m" 4) | rss_mib: $(summary "$m" 5) | pss_mib: $(summary "$m" 6) | cpu_total_s: $(summary "$m" 7) | cpu_idle_s: $(summary "$m" 8) | procs: $(summary "$m" 9) | windows: $(summary "$m" 10) | memcg_mib: $(summary "$m" 11)"
done
log "sizes_mib: electron_installer=$(awk "BEGIN {printf \"%.1f\", $APP_SIZE / 1048576}") rune_release_quick=$(awk "BEGIN {printf \"%.1f\", $(stat -c%s "$RQ_BIN") / 1048576}")"
[ -n "$RELEASE_BIN" ] && log "sizes_mib: rune_release_fatlto=$(awk "BEGIN {printf \"%.1f\", $(stat -c%s "$RELEASE_BIN") / 1048576}")" || true
log "per-process breakdowns: $WORK/tree-<label>-<run>.txt; screenshots: $WORK/shot-<label>-<run>.png"
log "raw runs table ($RUNS_TSV):"; cat "$RUNS_TSV"
if [ "$FAILED_RUNS" -ne 0 ]; then
    log "FAILED_RUNS=$FAILED_RUNS (failed runs are never recorded above)"
    exit 1
fi
for m in electron rune; do
    n=$(awk -F '\t' -v label="$m" '$1 == label' "$RUNS_TSV" | wc -l)
    [ "$n" -eq "$RUNS" ] || { log "expected $RUNS rows for $m, got $n"; exit 1; }
done
