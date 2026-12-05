//! Viewport pan-area calculation, zoom/pan transitions, and fullscreen UI control state.
//!
//! Geometry and timings match `web/packages/gallery/components/viewer/photoswipe-core.ts`
//! (`107`, `109-114`, `157-172`, `615-687`, `1550-1568`) and measured `docs/reference/web-ui/README.md`
//! at rev `82415ed`.

use crate::{FULLSCREEN_AUTO_HIDE_SECS, MAX_PRESET_WIDTH_PT, MAX_ZOOM_MULT, SECONDARY_ZOOM_MULT, Viewport};

/// Window/fullscreen and UI control visibility without encoded booleans (`photoswipe-core.ts:615-687`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ControlsState {
    WindowedVisible,
    WindowedHidden,
    FullscreenVisible { hide_at: f64 },
    FullscreenAutoHidden,
    FullscreenLockedHidden,
}

impl ControlsState {
    pub fn is_fullscreen(self) -> bool {
        matches!(
            self,
            Self::FullscreenVisible { .. } | Self::FullscreenAutoHidden | Self::FullscreenLockedHidden
        )
    }

    pub fn is_visible(self) -> bool {
        matches!(self, Self::WindowedVisible | Self::FullscreenVisible { .. })
    }

    pub fn hide_deadline(self) -> Option<f64> {
        match self {
            Self::FullscreenVisible { hide_at } => Some(hide_at),
            Self::WindowedVisible
            | Self::WindowedHidden
            | Self::FullscreenAutoHidden
            | Self::FullscreenLockedHidden => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ZoomState {
    Fit,
    Zoomed { scale: f32, pan_x: f32, pan_y: f32 },
}

#[derive(Clone, Copy)]
pub(crate) enum ControlsCommand {
    Toggle,
    Tap,
    ToggleFullscreen,
    PointerMoved,
    Wake,
}

pub(crate) enum ControlsOutcome {
    Unchanged,
    Changed { fullscreen_changed_to: Option<bool> },
}

#[derive(Clone, Copy)]
pub(crate) enum ZoomCommand {
    TogglePreset { focal_x: f32, focal_y: f32 },
    ScaleBy { factor: f32, focal_x: f32, focal_y: f32 },
    PanBy { dx: f32, dy: f32 },
}

/// Island-padded pan area (`photoswipe-core.ts:109-114`: 0 in fullscreen, 8 pt below 450 pt wide,
/// 35 pt vertical / 91 pt horizontal otherwise).
pub fn pan_area(viewport: Viewport, fullscreen: bool) -> (f32, f32) {
    if !viewport.is_valid() {
        return (0.0, 0.0);
    }
    let (pad_x, pad_y) = if fullscreen {
        (0.0, 0.0)
    } else if viewport.width < 450.0 {
        (16.0, 16.0)
    } else {
        (182.0, 70.0)
    };
    ((viewport.width - pad_x).max(0.0), (viewport.height - pad_y).max(0.0))
}

/// Initial `'fit'` scale for still images (`photoswipe-core.ts:157-172`: never upscales past 1.0).
pub fn fit_scale(img_w: u32, img_h: u32, pan_w: f32, pan_h: f32) -> f32 {
    if img_w == 0 || img_h == 0 || pan_w <= 0.0 || pan_h <= 0.0 {
        return 0.0;
    }
    (pan_w / img_w as f32).min(pan_h / img_h as f32).min(1.0)
}

/// Secondary preset zoom level (`Z` / tap image).
///
/// Rule: `min(1, 3x fit)`, lowered so the zoomed width stays within 4000 px, and
/// never below `fit` (then `Z` is a no-op). PhotoSwipe 5.4.4 computes the same in
/// `ZoomLevel._getSecondary` (`secondaryZoomLevel` default; ente sets no override),
/// and the uncapped case measures exactly `3x` fit in the reference captures
/// (`docs/reference/web-ui/README.md:52`: 480x640 fit to 1440x1920; the `Z` row of
/// the shortcuts modal, `FileViewer.tsx:1968-2047`). Small images (`fit == 1`) get a
/// preset of `1`, so `Z` never upscales them.
pub fn secondary_scale(fit: f32, img_w: u32) -> f32 {
    if !fit.is_finite() || fit <= 0.0 || img_w == 0 {
        return 0.0;
    }
    let mut target = (fit * SECONDARY_ZOOM_MULT).min(1.0);
    if img_w as f32 * target > MAX_PRESET_WIDTH_PT {
        target = MAX_PRESET_WIDTH_PT / img_w as f32;
    }
    // Upstream would select a sub-fit preset here (e.g. 0.8 on a 5000 px wide image
    // in a 6000 pt area); showing the fitted image smaller is plainly a bug, so the
    // preset clamps at fit and `Z` becomes a no-op instead (recorded in the ledger).
    target.clamp(fit, max_scale(fit))
}

/// Continuous zoom limit: `max(1, 4x fit)`. PhotoSwipe's `maxZoomLevel` default is
/// `4x` of fit (`photoswipe.com/adjusting-zoom-level/`; `1` is the original image
/// size), and 5.4.4 floors it at `1` so gestures always reach original pixels.
/// Small images (`fit == 1`, never upscaled per `fit_scale`) stop at `4`.
pub fn max_scale(fit: f32) -> f32 {
    (fit * MAX_ZOOM_MULT).max(1.0).max(fit)
}

/// Clamps center-relative pan `(pan_x, pan_y)` so the scaled image stays within the pan area.
pub fn clamp_pan(img_w: u32, img_h: u32, scale: f32, pan_w: f32, pan_h: f32, pan_x: f32, pan_y: f32) -> (f32, f32) {
    let max_x = ((img_w as f32 * scale - pan_w) * 0.5).max(0.0);
    let max_y = ((img_h as f32 * scale - pan_h) * 0.5).max(0.0);
    let x = if pan_x.is_finite() {
        pan_x.clamp(-max_x, max_x)
    } else {
        0.0
    };
    let y = if pan_y.is_finite() {
        pan_y.clamp(-max_y, max_y)
    } else {
        0.0
    };
    (x, y)
}

#[deny(clippy::wildcard_enum_match_arm)]
pub(crate) fn step_controls(controls: &mut ControlsState, now: f64, cmd: ControlsCommand) -> ControlsOutcome {
    let mut fullscreen_changed_to = None;
    let next = match (*controls, cmd) {
        (ControlsState::WindowedVisible, ControlsCommand::Toggle | ControlsCommand::Tap) => {
            ControlsState::WindowedHidden
        }
        (ControlsState::WindowedHidden, ControlsCommand::Toggle | ControlsCommand::Tap) => {
            ControlsState::WindowedVisible
        }
        // Official 82415ed photoswipe-core.ts:151,618-690: taps never set the H lock.
        (ControlsState::FullscreenVisible { .. }, ControlsCommand::Tap) => ControlsState::FullscreenAutoHidden,
        (ControlsState::FullscreenAutoHidden | ControlsState::FullscreenLockedHidden, ControlsCommand::Tap) => {
            ControlsState::FullscreenVisible {
                hide_at: now + FULLSCREEN_AUTO_HIDE_SECS,
            }
        }
        (ControlsState::FullscreenVisible { .. }, ControlsCommand::Toggle) => ControlsState::FullscreenLockedHidden,
        (ControlsState::FullscreenAutoHidden | ControlsState::FullscreenLockedHidden, ControlsCommand::Toggle) => {
            ControlsState::FullscreenVisible {
                hide_at: now + FULLSCREEN_AUTO_HIDE_SECS,
            }
        }
        (ControlsState::WindowedVisible | ControlsState::WindowedHidden, ControlsCommand::ToggleFullscreen) => {
            fullscreen_changed_to = Some(true);
            ControlsState::FullscreenVisible {
                hide_at: now + FULLSCREEN_AUTO_HIDE_SECS,
            }
        }
        (
            ControlsState::FullscreenVisible { .. }
            | ControlsState::FullscreenAutoHidden
            | ControlsState::FullscreenLockedHidden,
            ControlsCommand::ToggleFullscreen,
        ) => {
            fullscreen_changed_to = Some(false);
            ControlsState::WindowedVisible
        }
        (
            ControlsState::FullscreenVisible { .. } | ControlsState::FullscreenAutoHidden,
            ControlsCommand::PointerMoved,
        ) => ControlsState::FullscreenVisible {
            hide_at: now + FULLSCREEN_AUTO_HIDE_SECS,
        },
        (ControlsState::FullscreenVisible { hide_at }, ControlsCommand::Wake) if now >= hide_at => {
            ControlsState::FullscreenAutoHidden
        }
        (
            ControlsState::WindowedVisible | ControlsState::WindowedHidden | ControlsState::FullscreenLockedHidden,
            ControlsCommand::PointerMoved,
        )
        | (
            ControlsState::WindowedVisible
            | ControlsState::WindowedHidden
            | ControlsState::FullscreenVisible { .. }
            | ControlsState::FullscreenAutoHidden
            | ControlsState::FullscreenLockedHidden,
            ControlsCommand::Wake,
        ) => return ControlsOutcome::Unchanged,
    };
    let changed = controls.is_visible() != next.is_visible() || controls.is_fullscreen() != next.is_fullscreen();
    *controls = next;
    if changed || fullscreen_changed_to.is_some() {
        ControlsOutcome::Changed { fullscreen_changed_to }
    } else {
        ControlsOutcome::Unchanged
    }
}

#[deny(clippy::wildcard_enum_match_arm)]
pub(crate) fn step_zoom(
    zoom: &mut ZoomState,
    image_dims: Option<(u32, u32)>,
    viewport: Viewport,
    fullscreen: bool,
    cmd: ZoomCommand,
) -> bool {
    let Some((img_w, img_h)) = image_dims else {
        return false;
    };
    let (pan_w, pan_h) = pan_area(viewport, fullscreen);
    let fit = fit_scale(img_w, img_h, pan_w, pan_h);
    if fit <= 0.0 {
        return false;
    }
    let next = match (*zoom, cmd) {
        (ZoomState::Fit, ZoomCommand::TogglePreset { focal_x, focal_y }) => {
            let target = secondary_scale(fit, img_w);
            if target <= fit {
                return false;
            }
            let ratio = target / fit;
            let fx = if focal_x.is_finite() { focal_x } else { 0.0 };
            let fy = if focal_y.is_finite() { focal_y } else { 0.0 };
            let (pan_x, pan_y) = clamp_pan(
                img_w,
                img_h,
                target,
                pan_w,
                pan_h,
                fx * (1.0 - ratio),
                fy * (1.0 - ratio),
            );
            ZoomState::Zoomed {
                scale: target,
                pan_x,
                pan_y,
            }
        }
        (ZoomState::Zoomed { .. }, ZoomCommand::TogglePreset { .. }) => ZoomState::Fit,
        (
            ZoomState::Fit,
            ZoomCommand::ScaleBy {
                factor,
                focal_x,
                focal_y,
            },
        ) => {
            if !factor.is_finite() || factor <= 1.0 {
                return false;
            }
            let target = (fit * factor).clamp(fit, max_scale(fit));
            if target <= fit {
                return false;
            }
            let ratio = target / fit;
            let fx = if focal_x.is_finite() { focal_x } else { 0.0 };
            let fy = if focal_y.is_finite() { focal_y } else { 0.0 };
            let (pan_x, pan_y) = clamp_pan(
                img_w,
                img_h,
                target,
                pan_w,
                pan_h,
                fx * (1.0 - ratio),
                fy * (1.0 - ratio),
            );
            ZoomState::Zoomed {
                scale: target,
                pan_x,
                pan_y,
            }
        }
        (
            ZoomState::Zoomed { scale, pan_x, pan_y },
            ZoomCommand::ScaleBy {
                factor,
                focal_x,
                focal_y,
            },
        ) => {
            if !factor.is_finite() || factor <= 0.0 {
                return false;
            }
            // A neutral gesture requests no change; clamping it could still snap a
            // resized zoom back to Fit.
            if factor == 1.0 {
                return false;
            }
            let max = max_scale(fit);
            // Outside the resized range, only gestures back toward it count: a zoom
            // further out would shrink (above) or grow (below) away from the photo.
            if (scale > max && factor > 1.0) || (scale < fit && factor < 1.0) {
                return false;
            }
            let target = (scale * factor).clamp(fit, max);
            if target <= fit {
                ZoomState::Fit
            } else {
                let ratio = target / scale;
                let fx = if focal_x.is_finite() { focal_x } else { 0.0 };
                let fy = if focal_y.is_finite() { focal_y } else { 0.0 };
                let (nx, ny) = clamp_pan(
                    img_w,
                    img_h,
                    target,
                    pan_w,
                    pan_h,
                    fx - (fx - pan_x) * ratio,
                    fy - (fy - pan_y) * ratio,
                );
                ZoomState::Zoomed {
                    scale: target,
                    pan_x: nx,
                    pan_y: ny,
                }
            }
        }
        (ZoomState::Fit, ZoomCommand::PanBy { .. }) => return false,
        (ZoomState::Zoomed { scale, pan_x, pan_y }, ZoomCommand::PanBy { dx, dy }) => {
            if !dx.is_finite() || !dy.is_finite() {
                return false;
            }
            let (nx, ny) = clamp_pan(img_w, img_h, scale, pan_w, pan_h, pan_x + dx, pan_y + dy);
            if (nx - pan_x).abs() < 1e-4 && (ny - pan_y).abs() < 1e-4 {
                return false;
            }
            ZoomState::Zoomed {
                scale,
                pan_x: nx,
                pan_y: ny,
            }
        }
    };
    let changed = *zoom != next;
    *zoom = next;
    changed
}

/// Reclamps zoom after a viewport/fullscreen change: an active zoom keeps its scale
/// and only the pan is corrected — unless the resize lands exactly on it, in which
/// case it normalizes to `Fit` so the next `Z` selects the preset instead of just
/// renaming the same scale. `Fit` refits. (PhotoSwipe resizes the same way: it
/// compares the active scale with the new initial scale in `slide.js`, while the
/// gesture ceiling in `step_zoom` bounds new zooms.)
pub(crate) fn reclamp_zoom(zoom: &mut ZoomState, image_dims: Option<(u32, u32)>, viewport: Viewport, fullscreen: bool) {
    let ZoomState::Zoomed { scale, pan_x, pan_y } = *zoom else {
        return;
    };
    let Some((img_w, img_h)) = image_dims else {
        *zoom = ZoomState::Fit;
        return;
    };
    let (pan_w, pan_h) = pan_area(viewport, fullscreen);
    if pan_w <= 0.0 || pan_h <= 0.0 || !pan_w.is_finite() || !pan_h.is_finite() {
        // Unusable area (e.g. a zero-size window mid-resize): keep the zoom and fix
        // the pan on the next valid resize instead of collapsing to Fit.
        return;
    }
    let fit = fit_scale(img_w, img_h, pan_w, pan_h);
    if fit <= 0.0 || scale == fit {
        *zoom = ZoomState::Fit;
        return;
    }
    let (pan_x, pan_y) = clamp_pan(img_w, img_h, scale, pan_w, pan_h, pan_x, pan_y);
    *zoom = ZoomState::Zoomed { scale, pan_x, pan_y };
}
