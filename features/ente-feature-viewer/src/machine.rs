//! Viewer state machine ([`ViewerState`] / [`ViewerEvent`] / [`ViewerEffect`] + [`step`]).
//!
//! Every `ViewerState x ViewerEvent` pair, the modal overlay gate, and every keyboard
//! shortcut is matched exhaustively (`#[deny(clippy::wildcard_enum_match_arm)]`).
//! Behaviour matches the official Electron/web viewer at rev `82415ed` (`FileViewer.tsx`,
//! `photoswipe-core.ts`, `data-source-core.ts`, `download-progress.ts`, `FileInfo.tsx`).

use rune::Pixels;

use crate::keymap::{KeyAction, KeyInput, map_key};
use crate::reconcile::{self, open_mut};
use crate::slots::{DecodeFailure, DecodedImage};
use crate::viewport::{ControlsCommand, ControlsOutcome, ZoomCommand, step_controls, step_zoom};
use crate::{ControlsState, DownloadProgress, ZoomState};
use crate::{FULLSCREEN_AUTO_HIDE_SECS, PAN_STEP_PT, PanDir, Source, ViewerItem, Viewport};

/// The viewer lifecycle: shut, or open on a non-empty item list (`index < items.len()`).
#[derive(Debug)]
pub enum ViewerState {
    /// Zero items, zero decoded pixel bytes, zero armed timers. `next_attempt` stays
    /// monotonic across close/open so late answers from a closed session can never
    /// match a reopened one.
    Closed { next_attempt: u64 },
    /// Open on the gallery/album slice handed over at `Open`.
    Open(Box<OpenViewer>),
}

impl Default for ViewerState {
    fn default() -> Self {
        Self::new()
    }
}

impl ViewerState {
    pub fn new() -> Self {
        Self::Closed { next_attempt: 1 }
    }

    pub fn is_open(&self) -> bool {
        matches!(self, Self::Open(_))
    }

    /// Currently reserved decoded bytes (`0` when closed).
    pub fn reserved_bytes(&self) -> usize {
        match self {
            Self::Closed { .. } => 0,
            Self::Open(open) => open.reserved_bytes(),
        }
    }

    /// The single armed deadline, if any (backoff retry or fullscreen auto-hide).
    pub fn next_wake(&self) -> Option<f64> {
        match self {
            Self::Closed { .. } => None,
            Self::Open(open) => open.next_wake(),
        }
    }

    /// The open session's items (empty when closed), so the host can forward gallery
    /// timeline changes only when the list actually changed.
    pub fn items(&self) -> &[crate::ViewerItem] {
        match self {
            Self::Closed { .. } => &[],
            Self::Open(open) => &open.items,
        }
    }
}

use crate::open::{OpenViewer, OverlayState, TravelDir, WakeTracker, close_session, emit_timer, open_session};

/// Every input the viewer answers: lifecycle, navigation, gestures, keys, overlays,
/// retries, timers, timeline sync, and async completions carrying their attempt.
#[derive(Debug)]
pub enum ViewerEvent {
    Open {
        source: Source,
        items: Vec<ViewerItem>,
        index: usize,
        viewport: Viewport,
        /// The window is already fullscreen (e.g. restored that way): start with
        /// fullscreen controls instead of discovering it a frame late. No
        /// `SetFullscreen` is emitted — the window is already there.
        fullscreen: bool,
    },
    Close,
    Next,
    Prev,
    Resized {
        viewport: Viewport,
    },
    KeyPressed(KeyInput),
    /// Double-tap zoom gesture at the tap point (PR-3 binds it to the platform
    /// double-tap; official `doubleTapAction` defaults to `zoom` while a single tap
    /// toggles controls, so a single tap must never emit this). The focal point
    /// is in logical points measured from the viewport centre (`(0, 0)` zooms
    /// about the centre); PR-3 converts window coordinates before emitting.
    TapImage {
        focal_x: f32,
        focal_y: f32,
    },
    /// Pinch/scroll zoom about a focal point in logical points measured from
    /// the viewport centre (`(0, 0)` zooms about the centre).
    ZoomBy {
        factor: f32,
        focal_x: f32,
        focal_y: f32,
    },
    PanBy {
        dx: f32,
        dy: f32,
    },
    PointerMoved,
    ToggleZoom,
    ToggleControls,
    /// Background click / single touch tap: hide without H's persistent lock.
    TapBackground,
    OpenInfo,
    CloseInfo,
    OpenShortcuts,
    CloseShortcuts,
    OpenMoreMenu,
    CloseMoreMenu,
    ToggleFullscreen,
    /// The platform reports the window's actual fullscreen mode (e.g. the OS left
    /// fullscreen behind our back; official `fullscreenchange` listener in
    /// `photoswipe-core.ts:640-673`). Follows the report without emitting
    /// `SetFullscreen`, so an app-initiated toggle never fights the platform.
    WindowFullscreenChanged {
        fullscreen: bool,
    },
    Retry,
    Wake {
        timer: u64,
    },
    TimelineUpdated {
        items: Vec<ViewerItem>,
        clear_failed: bool,
    },
    /// The source machine exhausted its bounded retries for the current still image, or hit
    /// a failure a retry cannot fix. The viewer shows the retryable "Couldn't download"
    /// state (Electron `download-progress.ts:4-16` is the reference for its copy and Retry
    /// path) until a fresh fetch is requested; a non-retryable failure is terminal.
    SourceFailed {
        file_id: i64,
        retryable: bool,
    },
    SignedOut,
    FetchProgress {
        file_id: i64,
        attempt: u64,
        progress: DownloadProgress,
    },
    FetchReady {
        file_id: i64,
        attempt: u64,
        source: crate::FullSource,
    },
    FetchFailed {
        file_id: i64,
        attempt: u64,
        failure: crate::FetchFailure,
    },
    Decoded {
        file_id: i64,
        attempt: u64,
        result: Result<DecodedImage, DecodeFailure>,
    },
}

/// Effects for the caller (PR-2 services) to run: engine fetch, decode pool submit,
/// pixel hand-off, timers, fullscreen, gallery restore, and redraws. Never performed
/// inside [`step`].
///
/// Runner contract: every fetch/decode gets an absolute, attempt-tagged deadline,
/// including time queued for a decode permit. Completion and expiry arbitrate one
/// terminal answer; expiry returns `FetchFailed` with `FetchFailure::Transient` or `Decoded` with
/// `DecodeFailure::Rejected` for the issued attempt. Retire that attempt before
/// publishing; stale workers cannot publish again or release a live decode permit.
/// See `docs/design/viewer.md` for non-cancelable decode ownership.
#[derive(Debug)]
pub enum ViewerEffect {
    FetchFullFile {
        file_id: i64,
        attempt: u64,
    },
    CancelFullFile {
        file_id: i64,
        attempt: u64,
    },
    DecodeFull {
        file_id: i64,
        attempt: u64,
        max_bytes: usize,
        source: crate::FullSource,
    },
    /// Drop queued decodes older than `generation` (mirrors gallery `DecodeGeneration`).
    DecodeGeneration(u64),
    PaintFull {
        pixels: Pixels,
        image: ente_media::Rgba,
    },
    /// Downscale an over-limit decode on a blocking worker and answer through
    /// the normal `Decoded` path with fittable pixels (issue #57 stopgap: the
    /// decode lane will deliver fittable pixels itself). The slot stays
    /// `Decoding` under its live attempt — no Ready is published, no PaintFull
    /// emitted — so a stale answer (superseded attempt, retired slot) dies in
    /// the usual silence. `max_side` is read on the UI thread when the effect
    /// is issued: one atomic load, no pixel work there. The host keeps `exif`
    /// on the answer.
    Resample {
        file_id: i64,
        attempt: u64,
        decoded: DecodedImage,
        max_side: u32,
    },
    /// Arm the single pending timer. `Wake` runs on the same clock as the
    /// machine's deadlines, and the runner delivers it with `now >= deadline`.
    WakeAt {
        deadline: f64,
        timer: u64,
    },
    /// Drop the pending timer with this id (a no-op when PR-2 holds no timer or
    /// a newer one). Emitted when a step leaves nothing armed — e.g. hiding the
    /// controls with the auto-hide pending, or admitting the last due — so PR-2
    /// never keeps a stale callback: the stale id would be silent, but idle is
    /// zero work, including an unneeded wake-up.
    CancelWake {
        timer: u64,
    },
    SetFullscreen(bool),
    /// Closed: restore this gallery position (`FileListWithViewer.tsx:218-262` keeps the
    /// list; the effect carries what it needs to scroll back).
    Closed {
        index: usize,
        file_id: i64,
        opener_index: usize,
    },
    Rebuild,
}

/// The pure transition. Closed ignores everything but `Open`; open sessions step below.
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub fn step(state: &mut ViewerState, now: f64, event: ViewerEvent) -> Vec<ViewerEffect> {
    match state {
        ViewerState::Closed { .. } => match event {
            ViewerEvent::Open {
                source,
                items,
                index,
                viewport,
                fullscreen,
            } => open_session(state, now, source, items, index, viewport, fullscreen),
            ViewerEvent::Close
            | ViewerEvent::Next
            | ViewerEvent::Prev
            | ViewerEvent::Resized { .. }
            | ViewerEvent::KeyPressed(_)
            | ViewerEvent::TapImage { .. }
            | ViewerEvent::ZoomBy { .. }
            | ViewerEvent::PanBy { .. }
            | ViewerEvent::PointerMoved
            | ViewerEvent::ToggleZoom
            | ViewerEvent::ToggleControls
            | ViewerEvent::TapBackground
            | ViewerEvent::OpenInfo
            | ViewerEvent::CloseInfo
            | ViewerEvent::OpenShortcuts
            | ViewerEvent::CloseShortcuts
            | ViewerEvent::OpenMoreMenu
            | ViewerEvent::CloseMoreMenu
            | ViewerEvent::ToggleFullscreen
            | ViewerEvent::WindowFullscreenChanged { .. }
            | ViewerEvent::Retry
            | ViewerEvent::Wake { .. }
            | ViewerEvent::TimelineUpdated { .. }
            | ViewerEvent::SourceFailed { .. }
            | ViewerEvent::SignedOut
            | ViewerEvent::FetchProgress { .. }
            | ViewerEvent::FetchReady { .. }
            | ViewerEvent::FetchFailed { .. }
            | ViewerEvent::Decoded { .. } => Vec::new(),
        },
        ViewerState::Open(_) => step_open(state, now, event),
    }
}

#[deny(clippy::wildcard_enum_match_arm)]
fn step_open(state: &mut ViewerState, now: f64, event: ViewerEvent) -> Vec<ViewerEffect> {
    let mut fx = Vec::new();
    match event {
        ViewerEvent::Open {
            source,
            items,
            index,
            viewport,
            fullscreen,
        } => {
            return open_session(state, now, source, items, index, viewport, fullscreen);
        }
        ViewerEvent::Close | ViewerEvent::SignedOut => {
            close_session(state, &mut fx);
            return fx;
        }
        ViewerEvent::Next => {
            let Some(open) = open_mut(state) else {
                return fx;
            };
            if matches!(open.overlay, OverlayState::None | OverlayState::Info) {
                step_next(open, now, &mut fx);
            }
        }
        ViewerEvent::Prev => {
            let Some(open) = open_mut(state) else {
                return fx;
            };
            if matches!(open.overlay, OverlayState::None | OverlayState::Info) {
                step_prev(open, now, &mut fx);
            }
        }
        ViewerEvent::Resized { viewport } => {
            let Some(open) = open_mut(state) else {
                return fx;
            };
            if open.viewport != viewport {
                open.viewport = viewport;
                let dims = open.current_image_dims();
                crate::viewport::reclamp_zoom(&mut open.zoom, dims, viewport, open.controls.is_fullscreen());
                fx.push(ViewerEffect::Rebuild);
            }
        }
        ViewerEvent::KeyPressed(input) => {
            let action = match state {
                ViewerState::Open(open) => map_key(open.overlay, input),
                ViewerState::Closed { .. } => None,
            };
            if let Some(action) = action {
                return apply_key_action(state, now, action);
            }
        }
        ViewerEvent::TapImage { focal_x, focal_y } => {
            let Some(open) = open_mut(state) else {
                return fx;
            };
            if matches!(open.overlay, OverlayState::None) {
                apply_zoom_cmd(open, ZoomCommand::TogglePreset { focal_x, focal_y }, &mut fx);
            }
        }
        ViewerEvent::ZoomBy {
            factor,
            focal_x,
            focal_y,
        } => {
            let Some(open) = open_mut(state) else {
                return fx;
            };
            if matches!(open.overlay, OverlayState::None) {
                apply_zoom_cmd(
                    open,
                    ZoomCommand::ScaleBy {
                        factor,
                        focal_x,
                        focal_y,
                    },
                    &mut fx,
                );
            }
        }
        ViewerEvent::PanBy { dx, dy } => {
            let Some(open) = open_mut(state) else {
                return fx;
            };
            if matches!(open.overlay, OverlayState::None) {
                apply_zoom_cmd(open, ZoomCommand::PanBy { dx, dy }, &mut fx);
            }
        }
        ViewerEvent::PointerMoved => {
            let Some(open) = open_mut(state) else {
                return fx;
            };
            apply_controls_cmd(open, now, ControlsCommand::PointerMoved, &mut fx);
        }
        ViewerEvent::ToggleZoom => {
            let Some(open) = open_mut(state) else {
                return fx;
            };
            if matches!(open.overlay, OverlayState::None) {
                apply_zoom_cmd(
                    open,
                    ZoomCommand::TogglePreset {
                        focal_x: 0.0,
                        focal_y: 0.0,
                    },
                    &mut fx,
                );
            }
        }
        ViewerEvent::ToggleControls => {
            let Some(open) = open_mut(state) else {
                return fx;
            };
            if matches!(open.overlay, OverlayState::None) {
                apply_controls_cmd(open, now, ControlsCommand::Toggle, &mut fx);
            }
        }
        ViewerEvent::TapBackground => {
            let Some(open) = open_mut(state) else {
                return fx;
            };
            if matches!(open.overlay, OverlayState::None) {
                apply_controls_cmd(open, now, ControlsCommand::Tap, &mut fx);
            }
        }
        ViewerEvent::OpenInfo
        | ViewerEvent::CloseInfo
        | ViewerEvent::OpenShortcuts
        | ViewerEvent::CloseShortcuts
        | ViewerEvent::OpenMoreMenu
        | ViewerEvent::CloseMoreMenu => {
            let Some(open) = open_mut(state) else {
                return fx;
            };
            overlay::step_overlay(open, now, &event, &mut fx);
        }
        ViewerEvent::ToggleFullscreen => {
            let Some(open) = open_mut(state) else {
                return fx;
            };
            // The menu's fullscreen pick toggles and closes the menu in one
            // transition; the toggle always flips the chrome, so the menu's
            // unmount always rebuilds with it.
            if matches!(open.overlay, OverlayState::None | OverlayState::MoreMenu) {
                open.overlay = OverlayState::None;
                apply_controls_cmd(open, now, ControlsCommand::ToggleFullscreen, &mut fx);
            }
        }
        ViewerEvent::WindowFullscreenChanged { fullscreen } => {
            let Some(open) = open_mut(state) else {
                return fx;
            };
            if fullscreen != open.controls.is_fullscreen() {
                open.controls = if fullscreen {
                    ControlsState::FullscreenVisible {
                        hide_at: now + FULLSCREEN_AUTO_HIDE_SECS,
                    }
                } else {
                    ControlsState::WindowedVisible
                };
                let dims = open.current_image_dims();
                crate::viewport::reclamp_zoom(&mut open.zoom, dims, open.viewport, open.controls.is_fullscreen());
                fx.push(ViewerEffect::Rebuild);
            }
        }
        ViewerEvent::Retry => {
            let Some(open) = open_mut(state) else {
                return fx;
            };
            if matches!(open.overlay, OverlayState::None | OverlayState::Info) {
                reconcile::retry_current(open, now, &mut fx);
            }
        }
        ViewerEvent::Wake { timer } => {
            // A wake for any other attempt is stale: ignore it before touching the
            // session, so it changes neither schedule nor state.
            let fresh = match state {
                ViewerState::Open(open) => {
                    matches!(open.wake, WakeTracker::Armed { timer: t, .. } if t == timer)
                }
                ViewerState::Closed { .. } => false,
            };
            if !fresh {
                return fx;
            }
            let Some(open) = open_mut(state) else {
                return fx;
            };
            // Consume the timer; `emit_timer` below decides whether the next
            // deadline needs a fresh one.
            open.wake = WakeTracker::Unarmed;
            // The fullscreen auto-hide must not unmount the toolbar while the
            // `⋯` menu is open: the menu's anchor and its Esc/outside-click
            // focus return (`viewer-more`) live in that toolbar, and the menu
            // itself stays mounted. Retry/backoff admission below still runs —
            // only the chrome hide waits for the menu to close.
            if !matches!(open.overlay, OverlayState::MoreMenu) {
                apply_controls_cmd(open, now, ControlsCommand::Wake, &mut fx);
            }
            reconcile::reconcile_and_admit(open, now, &mut fx);
        }
        ViewerEvent::TimelineUpdated { items, clear_failed } => {
            if items.is_empty() {
                close_session(state, &mut fx);
                return fx;
            }
            let Some(open) = open_mut(state) else {
                return fx;
            };
            let current_id = open.current_item().id;
            let current_kind = open.current_item().kind;
            let opener_id = open.opener_id;
            if let Some(next) = items.iter().position(|it| it.id == current_id) {
                open.index = next;
                // The file survived but changed media kind (image to video or
                // back): the old zoom and pan belong to pixels that are gone.
                if items[next].kind != current_kind {
                    open.zoom = ZoomState::Fit;
                }
            } else {
                open.index = open.index.min(items.len() - 1);
                open.zoom = ZoomState::Fit;
            }
            open.opener_index = match items.iter().position(|it| it.id == opener_id) {
                Some(pos) => pos,
                None => open.opener_index.min(items.len() - 1),
            };
            open.items = items;
            if clear_failed {
                reconcile::clear_restored_failed(open);
            }
            reconcile::trim_thumbs_to_window(open);
            reconcile::reclaim_non_image_slots(open, &mut fx);
            reconcile::reconcile_and_admit(open, now, &mut fx);
            fx.push(ViewerEffect::Rebuild);
        }
        ViewerEvent::SourceFailed { file_id, retryable } => {
            let Some(open) = open_mut(state) else {
                return fx;
            };
            if reconcile::fail_source(open, file_id, retryable, &mut fx) {
                // The failed slide needs no further work, so the freed lane
                // admits the prefetched neighbours at once instead of waiting
                // for the next navigation: swiping onto them must find work
                // already in flight.
                reconcile::reconcile_and_admit(open, now, &mut fx);
                fx.push(ViewerEffect::Rebuild);
            }
        }
        ViewerEvent::FetchProgress {
            file_id,
            attempt,
            progress,
        } => {
            let Some(open) = open_mut(state) else {
                return fx;
            };
            reconcile::handle_slot_event(
                open,
                now,
                file_id,
                crate::slots::SlotEvent::FetchProgress { attempt, progress },
                &mut fx,
            );
        }
        ViewerEvent::FetchReady {
            file_id,
            attempt,
            source,
        } => {
            let Some(open) = open_mut(state) else {
                return fx;
            };
            reconcile::handle_slot_event(
                open,
                now,
                file_id,
                crate::slots::SlotEvent::FetchReady { attempt, source },
                &mut fx,
            );
        }
        ViewerEvent::FetchFailed {
            file_id,
            attempt,
            failure,
        } => {
            let Some(open) = open_mut(state) else {
                return fx;
            };
            reconcile::handle_slot_event(
                open,
                now,
                file_id,
                crate::slots::SlotEvent::FetchFailed { attempt, failure },
                &mut fx,
            );
        }
        ViewerEvent::Decoded {
            file_id,
            attempt,
            result,
        } => {
            let Some(open) = open_mut(state) else {
                return fx;
            };
            reconcile::handle_slot_event(
                open,
                now,
                file_id,
                crate::slots::SlotEvent::Decoded { attempt, result },
                &mut fx,
            );
        }
    }
    if let ViewerState::Open(open) = state {
        emit_timer(open, now, &mut fx);
    }
    fx
}

#[deny(clippy::wildcard_enum_match_arm)]
fn apply_key_action(state: &mut ViewerState, now: f64, action: KeyAction) -> Vec<ViewerEffect> {
    let mut fx = Vec::new();
    match action {
        KeyAction::CloseViewer => {
            close_session(state, &mut fx);
            return fx;
        }
        KeyAction::CloseInfo | KeyAction::CloseShortcuts => {
            let Some(open) = open_mut(state) else {
                return fx;
            };
            open.overlay = OverlayState::None;
            fx.push(ViewerEffect::Rebuild);
        }
        KeyAction::Prev => {
            let Some(open) = open_mut(state) else {
                return fx;
            };
            step_prev(open, now, &mut fx);
        }
        KeyAction::Next => {
            let Some(open) = open_mut(state) else {
                return fx;
            };
            step_next(open, now, &mut fx);
        }
        KeyAction::ToggleZoom => {
            let Some(open) = open_mut(state) else {
                return fx;
            };
            apply_zoom_cmd(
                open,
                ZoomCommand::TogglePreset {
                    focal_x: 0.0,
                    focal_y: 0.0,
                },
                &mut fx,
            );
        }
        KeyAction::ToggleControls => {
            let Some(open) = open_mut(state) else {
                return fx;
            };
            apply_controls_cmd(open, now, ControlsCommand::Toggle, &mut fx);
        }
        KeyAction::Pan(dir) => {
            // Mirrors the PhotoSwipe panner (`photoswipe-core.ts:1546-1562`).
            let (dx, dy) = match dir {
                PanDir::Up => (0.0, PAN_STEP_PT),
                PanDir::Down => (0.0, -PAN_STEP_PT),
                PanDir::Left => (PAN_STEP_PT, 0.0),
                PanDir::Right => (-PAN_STEP_PT, 0.0),
            };
            let Some(open) = open_mut(state) else {
                return fx;
            };
            apply_zoom_cmd(open, ZoomCommand::PanBy { dx, dy }, &mut fx);
        }
        KeyAction::OpenInfo => {
            let Some(open) = open_mut(state) else {
                return fx;
            };
            open.overlay = OverlayState::Info;
            fx.push(ViewerEffect::Rebuild);
        }
        KeyAction::ToggleFullscreen => {
            let Some(open) = open_mut(state) else {
                return fx;
            };
            apply_controls_cmd(open, now, ControlsCommand::ToggleFullscreen, &mut fx);
        }
        KeyAction::OpenShortcuts => {
            let Some(open) = open_mut(state) else {
                return fx;
            };
            open.overlay = OverlayState::Shortcuts;
            fx.push(ViewerEffect::Rebuild);
        }
    }
    if let ViewerState::Open(open) = state {
        emit_timer(open, now, &mut fx);
    }
    fx
}

/// PhotoSwipe loops (`loop` defaults to `true`, disabled below 3 slides), and ente
/// sets no `loop` override (`photoswipe-core.ts` options); the ends wrap on lists of
/// 3 or more, and clamp on shorter ones. A move records the travel direction for
/// the directional prefetch window; a clamped press records nothing.
fn step_next(open: &mut OpenViewer, now: f64, fx: &mut Vec<ViewerEffect>) {
    if open.index + 1 < open.items.len() {
        open.direction = TravelDir::Forward;
        move_to(open, now, open.index + 1, fx);
    } else if open.items.len() >= 3 {
        open.direction = TravelDir::Forward;
        move_to(open, now, 0, fx);
    }
}

fn step_prev(open: &mut OpenViewer, now: f64, fx: &mut Vec<ViewerEffect>) {
    if open.index > 0 {
        open.direction = TravelDir::Backward;
        move_to(open, now, open.index - 1, fx);
    } else if open.items.len() >= 3 {
        open.direction = TravelDir::Backward;
        move_to(open, now, open.items.len() - 1, fx);
    }
}

/// Slides have independent zoom (PhotoSwipe): moving resets to `Fit`.
fn move_to(open: &mut OpenViewer, now: f64, target: usize, fx: &mut Vec<ViewerEffect>) {
    open.index = target;
    open.zoom = ZoomState::Fit;
    reconcile::trim_thumbs_to_window(open);
    reconcile::reconcile_and_admit(open, now, fx);
    fx.push(ViewerEffect::Rebuild);
}

fn apply_controls_cmd(open: &mut OpenViewer, now: f64, cmd: ControlsCommand, fx: &mut Vec<ViewerEffect>) {
    if let ControlsOutcome::Changed { fullscreen_changed_to } = step_controls(&mut open.controls, now, cmd) {
        if let Some(fullscreen) = fullscreen_changed_to {
            fx.push(ViewerEffect::SetFullscreen(fullscreen));
        }
        let dims = open.current_image_dims();
        crate::viewport::reclamp_zoom(&mut open.zoom, dims, open.viewport, open.controls.is_fullscreen());
        fx.push(ViewerEffect::Rebuild);
    }
}

fn apply_zoom_cmd(open: &mut OpenViewer, cmd: ZoomCommand, fx: &mut Vec<ViewerEffect>) {
    let dims = open.current_image_dims();
    if step_zoom(&mut open.zoom, dims, open.viewport, open.controls.is_fullscreen(), cmd) {
        fx.push(ViewerEffect::Rebuild);
    }
}

#[cfg(test)]
#[path = "test_support.rs"]
mod support;

#[path = "overlay.rs"]
mod overlay;

#[cfg(test)]
#[path = "machine_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "overlay_tests.rs"]
mod overlay_tests;

#[cfg(test)]
#[path = "controls_tests.rs"]
mod controls_tests;

#[cfg(test)]
#[path = "budget_tests.rs"]
mod budget_tests;

#[cfg(test)]
#[path = "directional_tests.rs"]
mod directional_tests;

#[cfg(test)]
#[path = "decode_cap_tests.rs"]
mod decode_cap_tests;

#[cfg(test)]
#[path = "render_scale_tests.rs"]
mod render_scale_tests;

#[cfg(test)]
#[path = "timeline_tests.rs"]
mod timeline_tests;

#[cfg(test)]
#[path = "wake_tests.rs"]
mod wake_tests;

#[cfg(test)]
#[path = "property_tests.rs"]
mod property_tests;
