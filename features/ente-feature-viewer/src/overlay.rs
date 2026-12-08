//! Overlay open/close transitions: Info, Shortcuts and the `⋯` menu.
//!
//! Split from `machine` (file-size cap): the six overlay events share these
//! bodies. The `step` guards that select them stay in `machine`; the dialog and
//! menu themselves stay in `view`, `shortcuts` and `more_menu`.
//!
//! Closing the `⋯` menu counts as activity: it restarts the fullscreen hide
//! from here (the pointer-move path does the same for motion) so the toolbar
//! the Esc/outside-click focus return targets stays mounted. Windowed chrome
//! has no hide clock but still needs the menu-unmount redraw, so the restart
//! only stands in for the missing rebuild when nothing changed.

use super::{ViewerEffect, ViewerEvent, apply_controls_cmd};
use crate::open::{OpenViewer, OverlayState};
use crate::viewport::ControlsCommand;

/// Total transition table for the six overlay events: every `ViewerEvent`
/// variant is named, no wildcards. Non-overlay events are explicit no-ops.
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub(crate) fn step_overlay(open: &mut OpenViewer, now: f64, event: &ViewerEvent, fx: &mut Vec<ViewerEffect>) {
    match event {
        ViewerEvent::OpenInfo => {
            if matches!(open.overlay, OverlayState::None) {
                open.overlay = OverlayState::Info;
                fx.push(ViewerEffect::Rebuild);
            }
        }
        ViewerEvent::CloseInfo => {
            if matches!(open.overlay, OverlayState::Info) {
                open.overlay = OverlayState::None;
                fx.push(ViewerEffect::Rebuild);
            }
        }
        ViewerEvent::OpenShortcuts => {
            // The menu's Shortcuts pick replaces the menu with the dialog; the
            // dialog's own modal then owns focus.
            if matches!(open.overlay, OverlayState::None | OverlayState::MoreMenu) {
                open.overlay = OverlayState::Shortcuts;
                fx.push(ViewerEffect::Rebuild);
            }
        }
        ViewerEvent::CloseShortcuts => {
            if matches!(open.overlay, OverlayState::Shortcuts) {
                open.overlay = OverlayState::None;
                fx.push(ViewerEffect::Rebuild);
            }
        }
        ViewerEvent::OpenMoreMenu => {
            if matches!(open.overlay, OverlayState::None) {
                open.overlay = OverlayState::MoreMenu;
                fx.push(ViewerEffect::Rebuild);
            }
        }
        ViewerEvent::CloseMoreMenu => {
            close_more_menu(open, now, fx);
        }
        ViewerEvent::Open { .. }
        | ViewerEvent::Close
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
        | ViewerEvent::Decoded { .. } => {}
    }
}

/// Close the `⋯` menu and treat the close as activity: the pointer-move command
/// re-arms a fullscreen hide (or reveals auto-hidden chrome); when the chrome
/// is windowed there is no clock to restart, so the menu unmount emits its own
/// redraw instead. The modal's `Esc`/outside-click dismissal routes through
/// `input(CloseMoreMenu)`, the same transition as the event below.
pub(crate) fn close_more_menu(open: &mut OpenViewer, now: f64, fx: &mut Vec<ViewerEffect>) {
    if !matches!(open.overlay, OverlayState::MoreMenu) {
        return;
    }
    open.overlay = OverlayState::None;
    let before = fx.len();
    apply_controls_cmd(open, now, ControlsCommand::PointerMoved, fx);
    if fx.len() == before {
        fx.push(ViewerEffect::Rebuild);
    }
}
