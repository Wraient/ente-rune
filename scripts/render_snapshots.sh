#!/bin/sh
# Render every CI headless snapshot scene. Single source of truth for the scene list:
# .github/workflows/ci.yml and .github/workflows/visual-baselines.yml both call this.
# Usage: scripts/render_snapshots.sh <ente-desktop-binary> <outdir>
# Every render and size check fails loudly (checklist #23); the synthetic --fixture
# library needs no network or credentials, and --settle waits until the visible
# thumbnails are decoded (App::settle_ready).
set -eu
bin="${1:?usage: render_snapshots.sh <ente-desktop-binary> <outdir>}"
out="${2:?usage: render_snapshots.sh <ente-desktop-binary> <outdir>}"
test -x "$bin"
mkdir -p "$out"
snap() {
  name="$1"
  shift
  "$bin" --fixture 10000 --settle --snap "$out/$name.png" "$@"
  test "$(stat -c %s "$out/$name.png")" -gt 10000
}
for theme in dark light; do
  snap "gallery-$theme" --scene gallery --theme "$theme"
  snap "auth-shell-$theme" --scene auth-shell --theme "$theme"
  snap "auth-shell-narrow-$theme" --scene auth-shell --size 800x700 --theme "$theme"
done
snap gallery-1920x1080 --scene gallery --size 1920x1080
snap gallery-600x710 --scene gallery --size 600x710
snap gallery-mid --scene gallery-mid
snap albums --scene albums
snap gallery-empty --scene gallery-empty
