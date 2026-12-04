#!/usr/bin/env bash
# bench/compare.sh — reproducible first-screen comparison:
#   official Ente Photos Desktop v2.0.0 (AppImage) vs this repo's ente-desktop.
#
# What it measures, per app, at the unauthenticated first screen on one machine:
#   cold start to first window (s), RSS/PSS summed over the whole process tree
#   after 60 s idle (MiB), CPU time consumed during that 60 s idle (s),
#   on-disk/installer size (MiB). 3 runs each; reports median and range.
#
# Method: a private Xvnc headless display per run (never the user's screen),
# isolated HOME/XDG dirs per run (the Electron app never touches the real
# profile; everything it launches is killed afterwards). First window is the
# first viewable top-level X window (bench/xprobe.py); memory/CPU come from
# /proc over the whole tree (bench/proctree.py). Contention with other cargo
# builds is checked before every run and recorded.
#
# Usage: bench/compare.sh [--runs N] [--idle S]
# Output: human-readable log on stdout; raw per-run numbers inline.
# The AppImage downloads to a temp dir OUTSIDE the repo; nothing is committed
# except this script, its helpers and bench/COMPARISON.md (written by hand
# from this script's output — no invented numbers, ever).
set -euo pipefail

RUNS=3
IDLE_S=60
while [ $# -gt 0 ]; do
    case "$1" in
        --runs) RUNS="$2"; shift 2 ;;
        --idle) IDLE_S="$2"; shift 2 ;;
        *) echo "usage: bench/compare.sh [--runs N] [--idle S]" >&2; exit 2 ;;
    esac
done

REPO="$(cd "$(dirname "$0")/.." && pwd)"
APP_URL="https://github.com/ente/photos-desktop/releases/download/v2.0.0/ente-2.0.0-x86_64.AppImage"
APP_SHA512_B64="232JDuPN6syMDPctKLQBSQiOoFr3IYJEGUNju47awKtEN41eMZikf6/cjkNExwBb+qs2bkKisM9oK2QaKILzVw=="
APP_SIZE=185427880
WORK="${TMPDIR:-/tmp}/ente-compare.$$"
mkdir -p "$WORK"

log() { printf '%s\n' "$*"; }
need() { command -v "$1" >/dev/null || { echo "missing: $1" >&2; exit 1; }; }
for c in Xvnc xdpyinfo python3 curl sha512sum stat awk sort import getconf date; do need "$c"; done
[ -x "$HOME/.local/bin/build-slot" ] || need build-slot

CLK_TCK=$(getconf CLK_TCK)
CPU_MODEL=$(grep -m1 'model name' /proc/cpuinfo | cut -d: -f2 | xargs)
MEM_KB=$(awk '/^MemTotal:/ {print $2}' /proc/meminfo)
KERNEL=$(uname -r)
log "machine: $CPU_MODEL | mem_kib=$MEM_KB | kernel=$KERNEL"
log "workdir: $WORK (outside the repo; deleted artefacts listed at the end)"

# --- official AppImage -------------------------------------------------------
APPIMAGE="$WORK/ente-2.0.0-x86_64.AppImage"
if [ ! -f "$APPIMAGE" ]; then
    log "downloading $APP_URL"
    curl -fL -o "$APPIMAGE" "$APP_URL"
fi
SIZE=$(stat -c%s "$APPIMAGE")
[ "$SIZE" = "$APP_SIZE" ] || { echo "size mismatch: $SIZE != $APP_SIZE" >&2; exit 1; }
echo "$APP_SHA512_B64" | base64 -d > "$WORK/expected.sha512raw"
ACTUAL=$(sha512sum "$APPIMAGE" | awk '{print $1}')
EXPECTED=$(od -A n -t x1 "$WORK/expected.sha512raw" | tr -d ' \n')
[ "$ACTUAL" = "$EXPECTED" ] || { echo "sha512 mismatch" >&2; exit 1; }
chmod +x "$APPIMAGE"
log "electron: $APP_URL"
log "electron: size_bytes=$SIZE sha512=$ACTUAL"

# --- ente-desktop builds -----------------------------------------------------
contention() { pgrep -a 'cargo|rustc' || true; }
log "contention before build:"; contention

SLOT="$HOME/.local/bin/build-slot"
TARGET_DIR=$($SLOT cargo metadata --no-deps --format-version 1 | python3 -c "import json,sys; print(json.load(sys.stdin)['target_directory'])")
log "cargo target dir: $TARGET_DIR"
$SLOT cargo build --locked -p ente-desktop --profile release-quick
RQ_BIN="$TARGET_DIR/release-quick/ente-desktop"
[ -x "$RQ_BIN" ] || { echo "no binary at $RQ_BIN" >&2; exit 1; }
log "ente-rune release-quick: $(stat -c%s "$RQ_BIN") bytes"

RELEASE_BIN="$TARGET_DIR/release/ente-desktop"
if [ "$(df --output=avail -k ~ | tail -1)" -ge 10485760 ]; then
    log "disk >= 10 GiB free: also building fat-LTO release (size only)"
    $SLOT cargo build --locked -p ente-desktop --profile release
    log "ente-rune release (fat-LTO): $(stat -c%s "$RELEASE_BIN") bytes"
else
    log "disk < 10 GiB free: skipping fat-LTO release build (saying so, per brief)"
    RELEASE_BIN=""
fi

# --- measurement -------------------------------------------------------------
free_display() {
    n=97
    while [ -e "/tmp/.X$n-lock" ]; do n=$((n + 1)); done
    echo "$n"
}

kill_tree() {
    # $1 = root pid: TERM the whole tree, then KILL survivors.
    python3 "$REPO/bench/proctree.py" "$1" 2>/dev/null | awk '$1 != "TOTAL" {print $1}' | xargs -r kill -TERM 2>/dev/null || true
    sleep 2
    python3 "$REPO/bench/proctree.py" "$1" 2>/dev/null | awk '$1 != "TOTAL" {print $1}' | xargs -r kill -KILL 2>/dev/null || true
}

# measure LABEL CMD... — one cold start + IDLE_S idle; appends to $WORK/runs.tsv:
# label run cold_s rss_kib pss_kib cpu_s procs windows
measure() {
    label="$1"; run="$2"; shift 2
    log "--- run $run: $label ---"
    log "contention:"; contention
    D=$(free_display)
    Xvnc ":$D" -geometry 1280x800 -depth 24 -rfbport 0 -SecurityTypes None > "$WORK/xvnc-$label-$run.log" 2>&1 &
    XVNC_PID=$!
    for _ in $(seq 1 50); do DISPLAY=":$D" xdpyinfo >/dev/null 2>&1 && break; sleep 0.2; done
    export DISPLAY=":$D"
    unset WAYLAND_DISPLAY
    export HOME="$WORK/home-$label-$run"
    mkdir -p "$HOME"
    START_NS=$(date +%s%N)
    "$@" > "$WORK/app-$label-$run.log" 2>&1 &
    APP_PID=$!
    FIRST=""
    for _ in $(seq 1 600); do
        FIRST=$(python3 "$REPO/bench/xprobe.py" | head -1)
        [ -n "$FIRST" ] && break
        sleep 0.2
    done
    END_NS=$(date +%s%N)
    if [ -z "$FIRST" ]; then
        log "run $run $label: NO WINDOW within 120 s (see $WORK/app-$label-$run.log)"
        kill_tree "$APP_PID"; kill "$XVNC_PID" 2>/dev/null || true
        return 1
    fi
    COLD_S=$(awk "BEGIN {printf \"%.1f\", ($END_NS - $START_NS) / 1000000000}")
    CPU0=$(python3 "$REPO/bench/proctree.py" "$APP_PID" 2>/dev/null | awk '$1 == "TOTAL" {print $4}')
    WAIT_S=$(awk "BEGIN {d = $IDLE_S - ($END_NS - $START_NS) / 1000000000; printf \"%d\", (d > 0 ? d : 0)}")
    sleep "$WAIT_S"
    import -window root "$WORK/shot-$label-$run.png" 2>/dev/null || true
    SNAP=$(python3 "$REPO/bench/proctree.py" "$APP_PID" 2>/dev/null)
    echo "$SNAP" > "$WORK/tree-$label-$run.txt"
    TOTAL=$(echo "$SNAP" | awk '$1 == "TOTAL"')
    RSS_KIB=$(echo "$TOTAL" | awk '{print $2}');
    PSS_KIB=$(echo "$TOTAL" | awk '{print $3}');
    CPU1=$(echo "$TOTAL" | awk '{print $4}');
    PROCS=$(echo "$TOTAL" | awk '{print $5}');
    CPU_S=$(awk "BEGIN {printf \"%.1f\", ($CPU1 - ${CPU0:-0}) / $CLK_TCK}")
    RSS_MIB=$(awk "BEGIN {printf \"%.1f\", $RSS_KIB / 1024}")
    PSS_MIB=$(awk "BEGIN {printf \"%.1f\", $PSS_KIB / 1024}")
    WINDOWS=$(python3 "$REPO/bench/xprobe.py" | wc -l)
    log "run $run $label: cold_s=$COLD_S rss_mib=$RSS_MIB pss_mib=$PSS_MIB cpu_s=$CPU_S procs=$PROCS windows=$WINDOWS first='$FIRST'"
    printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n' "$label" "$run" "$COLD_S" "$RSS_MIB" "$PSS_MIB" "$CPU_S" "$PROCS" "$WINDOWS" >> "$WORK/runs.tsv"
    kill_tree "$APP_PID"; wait "$APP_PID" 2>/dev/null || true
    kill "$XVNC_PID" 2>/dev/null || true; wait "$XVNC_PID" 2>/dev/null || true
    return 0
}

summary() {
    # $1 = label, $2 = column (3..8): median + range over runs.tsv.
    awk -F '\t' -v label="$1" -v col="$2" '$1 == label {print $col}' "$WORK/runs.tsv" | sort -n | awk '
        {a[NR] = $1} END {
            if (NR == 0) {print "n=0"; exit}
            med = (NR % 2) ? a[(NR + 1) / 2] : (a[NR / 2] + a[NR / 2 + 1]) / 2
            printf "n=%d median=%s range=%s..%s\n", NR, med, a[1], a[NR]
        }'
}

i=1
while [ "$i" -le "$RUNS" ]; do measure electron "$i" "$APPIMAGE" || true; i=$((i + 1)); done
i=1
while [ "$i" -le "$RUNS" ]; do measure rune "$i" "$RQ_BIN" || true; i=$((i + 1)); done

log "=== summary (median, range) ==="
for m in electron rune; do
    log "[$m] cold_s: $(summary "$m" 3) | rss_mib: $(summary "$m" 4) | pss_mib: $(summary "$m" 5) | cpu_s: $(summary "$m" 6) | procs: $(summary "$m" 7) | windows: $(summary "$m" 8)"
done
log "sizes_mib: electron_installer=$(awk "BEGIN {printf \"%.1f\", $SIZE / 1048576}") rune_release_quick=$(awk "BEGIN {printf \"%.1f\", $(stat -c%s "$RQ_BIN") / 1048576}")"
[ -n "$RELEASE_BIN" ] && log "sizes_mib: rune_release_fatlto=$(awk "BEGIN {printf \"%.1f\", $(stat -c%s "$RELEASE_BIN") / 1048576}")"
log "per-process breakdowns: $WORK/tree-<label>-<run>.txt; screenshots: $WORK/shot-<label>-<run>.png"
log "raw runs table ($WORK/runs.tsv):"; cat "$WORK/runs.tsv"
