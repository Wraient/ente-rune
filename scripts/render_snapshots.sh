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
  snap "albums-$theme" --scene albums --theme "$theme"
  snap "albums-narrow-$theme" --scene albums --size 800x700 --theme "$theme"
  snap "albums-empty-$theme" --scene albums-empty --theme "$theme"
  snap "albums-loading-$theme" --scene albums-loading --theme "$theme"
  snap "albums-failed-$theme" --scene albums-failed --theme "$theme"
  for page in album-page album-page-filename album-page-loading album-page-empty album-page-failed; do
    snap "$page-$theme" --scene "$page" --theme "$theme"
  done
  snap "album-page-narrow-$theme" --scene album-page --size 390x710 --theme "$theme"
  for menu in album-menu album-menu-busy album-menu-failed; do
    snap "$menu-$theme" --scene "$menu" --theme "$theme" --size 800x600
  done
  # The sidebar's settled wide panel and narrow drawer; --at lands their first-frame /
  # entrance motion before the capture.
  snap "sidebar-open-$theme" --scene sidebar-open --theme "$theme" --at 0.6
  snap "sidebar-drawer-open-$theme" --scene sidebar-drawer-open --size 800x700 --theme "$theme" --at 0.6
  snap "gallery-video-badges-$theme" --scene gallery-video-badges --theme "$theme"
  snap "gallery-selection-none-$theme" --scene gallery-selection-none --theme "$theme"
  snap "gallery-selecting-$theme" --scene gallery-selecting --theme "$theme"
  snap "gallery-selection-day-$theme" --scene gallery-selection-day --theme "$theme"
  # Trash/Archive screens (T4): every T2 fixture scene through the shell.
  for trash_scene in trash trash-selected trash-confirm-empty trash-emptying trash-empty-failed \
    trash-confirm-delete trash-restore trash-op-failed trash-loading trash-loading-more \
    trash-failed trash-empty archive archive-selected archive-pending archive-loading \
    archive-failed archive-empty; do
    snap "$trash_scene-$theme" --scene "$trash_scene" --theme "$theme"
  done
  # Hidden section (H3): every fixture scene through the shell.
  for hidden_scene in hidden hidden-selected hidden-unhide hidden-album hidden-pending hidden-op-failed hidden-loading hidden-failed hidden-empty hidden-empty-items hidden-password hidden-password-verifying hidden-password-error; do
    snap "$hidden_scene-$theme" --scene "$hidden_scene" --theme "$theme"
  done
  # Search dialog/results (S3): every S2 fixture scene through the shell.
  for search_scene in search-empty search-suggestions search-results search-results-empty search-failed; do
    snap "$search_scene-$theme" --scene "$search_scene" --theme "$theme"
  done
  # Upload session panels: the shell mounts U2's fixture panel over the gallery.
  for upload_scene in upload-uploading upload-confirm-stop upload-cancelling upload-done upload-done-retry; do
    snap "$upload_scene-$theme" --scene "$upload_scene" --theme "$theme"
  done
  snap "auth-shell-$theme" --scene auth-shell --theme "$theme"
  snap "auth-shell-narrow-$theme" --scene auth-shell --size 800x700 --theme "$theme"
  snap "auth-boot-failed-$theme" --scene auth-boot-failed --theme "$theme"
  snap "auth-unsupported-$theme" --scene auth-unsupported --theme "$theme"
  snap "auth-passkey-waiting-$theme" --scene auth-passkey-waiting --theme "$theme"
  snap "auth-passkey-stalled-$theme" --scene auth-passkey-stalled --theme "$theme"
  snap "auth-passkey-only-$theme" --scene auth-passkey-only --theme "$theme"
  snap "auth-2fa-$theme" --scene auth-2fa --theme "$theme"
  snap "auth-2fa-filled-$theme" --scene auth-2fa-filled --theme "$theme"
  snap "auth-2fa-error-$theme" --scene auth-2fa-error --theme "$theme"
  snap "auth-2fa-busy-$theme" --scene auth-2fa-busy --theme "$theme"
  snap "auth-signout-confirm-$theme" --scene auth-signout-confirm --theme "$theme"
  snap "auth-signout-not-admitted-$theme" --scene auth-signout-not-admitted --theme "$theme"
  snap "auth-signing-out-$theme" --scene auth-signing-out --theme "$theme"
  snap "auth-signout-failed-$theme" --scene auth-signout-failed --theme "$theme"
  snap "auth-email-$theme" --scene auth-email --theme "$theme"
  snap "auth-email-busy-$theme" --scene auth-email-busy --theme "$theme"
  snap "auth-email-error-$theme" --scene auth-email-error --theme "$theme"
  snap "auth-code-$theme" --scene auth-code --theme "$theme"
  snap "auth-code-busy-$theme" --scene auth-code-busy --theme "$theme"
  snap "auth-code-cooldown-$theme" --scene auth-code-cooldown --theme "$theme"
  snap "auth-code-error-$theme" --scene auth-code-error --theme "$theme"
  snap "auth-code-sending-$theme" --scene auth-code-sending --theme "$theme"
  snap "auth-code-resend-error-$theme" --scene auth-code-resend-error --theme "$theme"
  snap "auth-email-empty-$theme" --scene auth-email-empty --theme "$theme"
  snap "auth-email-invalid-$theme" --scene auth-email-invalid --theme "$theme"
  snap "auth-code-incomplete-$theme" --scene auth-code-incomplete --theme "$theme"
  snap "auth-password-$theme" --scene auth-password --theme "$theme"
  snap "auth-password-narrow-$theme" --scene auth-password --size 800x700 --theme "$theme"
  snap "auth-password-shown-$theme" --scene auth-password-shown --theme "$theme"
  snap "auth-password-filled-$theme" --scene auth-password-filled --theme "$theme"
  snap "auth-password-busy-$theme" --scene auth-password-busy --theme "$theme"
  snap "auth-password-error-$theme" --scene auth-password-error --theme "$theme"
  snap "auth-password-empty-$theme" --scene auth-password-empty --theme "$theme"
  snap "auth-recover-$theme" --scene auth-recover --theme "$theme"
  snap "auth-recover-filled-$theme" --scene auth-recover-filled --theme "$theme"
  snap "auth-recover-busy-$theme" --scene auth-recover-busy --theme "$theme"
  snap "auth-recover-error-$theme" --scene auth-recover-error --theme "$theme"
  snap "auth-recover-empty-$theme" --scene auth-recover-empty --theme "$theme"
  snap "auth-recover-help-$theme" --scene auth-recover-help --theme "$theme"
  snap "auth-recover-2fa-$theme" --scene auth-recover-2fa --theme "$theme"
  snap "auth-recover-2fa-help-$theme" --scene auth-recover-2fa-help --theme "$theme"
  snap "auth-change-password-$theme" --scene auth-change-password --theme "$theme"
  snap "auth-change-password-strong-$theme" --scene auth-change-password-strong --theme "$theme"
  snap "auth-change-password-weak-$theme" --scene auth-change-password-weak --theme "$theme"
  snap "auth-change-password-mismatch-$theme" --scene auth-change-password-mismatch --theme "$theme"
  snap "auth-change-password-busy-$theme" --scene auth-change-password-busy --theme "$theme"
  snap "auth-change-password-error-$theme" --scene auth-change-password-error --theme "$theme"
  for scene in loading progress progress-unknown decoding ready-fit ready-zoomed controls-hidden fullscreen auto-hidden failed-retry failed-permanent unsupported; do
    snap "viewer-$scene-$theme" --scene "viewer-$scene" --theme "$theme"
  done
  snap "viewer-narrow-$theme" --scene viewer-narrow --size 390x710 --theme "$theme"
  snap "viewer-shortcuts-$theme" --scene viewer-shortcuts --theme "$theme"
  snap "viewer-shortcuts-narrow-$theme" --scene viewer-shortcuts --size 390x710 --theme "$theme"
  snap "viewer-more-menu-$theme" --scene viewer-more-menu --theme "$theme"
  # Frame 0 decodes and uploads; the fence settles on a later frame, so capture at 0.1 s.
  snap "viewer-fit-texture-$theme" --scene viewer-fit-texture --at 0.1 --theme "$theme"
  snap "viewer-open-$theme" --scene viewer-open --at 0.1 --theme "$theme"
done
snap gallery-1920x1080 --scene gallery --size 1920x1080
snap gallery-600x710 --scene gallery --size 600x710
snap gallery-mid --scene gallery-mid
for theme in dark light; do
  # Time-based 250 ms opacity tweens need real dt before the snap; the frames before
  # `--at` advance the clock (tooling/headless/frame.rs), so 0.4 s lands the fade.
  snap "gallery-scrubber-hover-$theme" --scene gallery-scrubber-hover --theme "$theme" --at 0.4
  snap "gallery-scrubber-focus-$theme" --scene gallery-scrubber-focus --theme "$theme" --at 0.4
done
snap gallery-empty --scene gallery-empty
