//! OS fullscreen follow-up: explicit sync machine for the viewer.
//!
//! The window is the source of truth; the machine never assumes a request.
//! `view` feeds OS reports in, `input`/layout reconcile through it.

/// Explicit sync machine (no encoded state — one enum, total step below).
/// never assumes a request. A `Requested` state was deliberately left out: a
/// denied request has no verdict signal at this Rune rev, so suppressing the
/// follow-up while "in flight" would leave refused chrome stale indefinitely.
/// Level-triggered reconcile converges both confirmation and refusal; the
/// same-turn flicker it permits is bounded by the frame rate and self-corrects.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum WindowFullscreenSync {
    /// No OS report seen yet; nothing to reconcile against.
    #[default]
    Unseen,
    /// A fixture scene declares fullscreen chrome without a window behind it.
    /// OS reports never dislodge it; only real confirmation syncs it.
    Assumed,
    /// Last OS-reported window state. The poll below follows it whenever the
    /// machine disagrees — including open-into-fullscreen and a refused
    /// request, which edge-triggered designs miss.
    Synced(bool),
}

/// Inputs to the window-fullscreen sync machine. `Observed` arrives from the
/// view on every build (`Cx::is_full_screen`); `Reconcile` arrives from
/// `input`/layout with what the machine currently shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SyncEvent {
    Observed(bool),
    Reconcile { showing: bool },
}

/// Total transition table: every state × event pair is named, no wildcards.
/// The follow-up (`Some`) tells the caller to dispatch
/// `WindowFullscreenChanged`; the machine itself reconciles (no-op if it
/// already matches), so converging never churns.
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub(crate) fn step_sync(state: WindowFullscreenSync, event: SyncEvent) -> (WindowFullscreenSync, Option<bool>) {
    match (state, event) {
        // First sighting baselines; the poll below converges the machine
        // (open-into-fullscreen flips here, the usual case reconciles silent).
        (WindowFullscreenSync::Unseen, SyncEvent::Observed(have)) => (WindowFullscreenSync::Synced(have), None),
        (WindowFullscreenSync::Unseen, SyncEvent::Reconcile { .. }) => (WindowFullscreenSync::Unseen, None),
        // Fixture fiction holds until the OS actually confirms it.
        (WindowFullscreenSync::Assumed, SyncEvent::Observed(true)) => (WindowFullscreenSync::Synced(true), None),
        (WindowFullscreenSync::Assumed, SyncEvent::Observed(false)) => (WindowFullscreenSync::Assumed, None),
        (WindowFullscreenSync::Assumed, SyncEvent::Reconcile { .. }) => (WindowFullscreenSync::Assumed, None),
        // Steady state tracks the OS; the poll follows real divergences.
        (WindowFullscreenSync::Synced(_), SyncEvent::Observed(have)) => (WindowFullscreenSync::Synced(have), None),
        (WindowFullscreenSync::Synced(have), SyncEvent::Reconcile { showing }) if showing == have => {
            (WindowFullscreenSync::Synced(have), None)
        }
        (WindowFullscreenSync::Synced(have), SyncEvent::Reconcile { .. }) => {
            (WindowFullscreenSync::Synced(have), Some(have))
        }
    }
}

#[cfg(test)]
mod sync_tests {
    use super::{SyncEvent, WindowFullscreenSync, step_sync};

    fn next_state(state: WindowFullscreenSync, event: SyncEvent) -> (WindowFullscreenSync, Option<bool>) {
        step_sync(state, event)
    }

    #[test]
    fn unseen_first_sighting_baselines() {
        // The first sighting only records; the poll converges the machine
        // (open-into-fullscreen flips there, the usual case is a no-op).
        assert_eq!(
            next_state(WindowFullscreenSync::Unseen, SyncEvent::Observed(true)),
            (WindowFullscreenSync::Synced(true), None)
        );
        assert_eq!(
            next_state(WindowFullscreenSync::Unseen, SyncEvent::Observed(false)),
            (WindowFullscreenSync::Synced(false), None)
        );
        assert_eq!(
            next_state(WindowFullscreenSync::Unseen, SyncEvent::Reconcile { showing: false }),
            (WindowFullscreenSync::Unseen, None)
        );
    }

    #[test]
    fn steady_state_tracks_the_os_and_follows_divergence() {
        assert_eq!(
            next_state(WindowFullscreenSync::Synced(false), SyncEvent::Observed(false)),
            (WindowFullscreenSync::Synced(false), None)
        );
        // Refused (or lapsed) requests converge: the machine reverts on the
        // next reconcile instead of holding stale chrome.
        assert_eq!(
            next_state(
                WindowFullscreenSync::Synced(false),
                SyncEvent::Reconcile { showing: true }
            ),
            (WindowFullscreenSync::Synced(false), Some(false))
        );
        assert_eq!(
            next_state(WindowFullscreenSync::Synced(true), SyncEvent::Observed(false)),
            (WindowFullscreenSync::Synced(false), None)
        );
        assert_eq!(
            next_state(
                WindowFullscreenSync::Synced(true),
                SyncEvent::Reconcile { showing: true }
            ),
            (WindowFullscreenSync::Synced(true), None)
        );
    }

    #[test]
    fn fixture_assumption_holds_until_confirmed() {
        // No window stands behind fixture chrome: unconfirmed reports never
        // dislodge it, so interactive fixture tests stay stable.
        assert_eq!(
            next_state(WindowFullscreenSync::Assumed, SyncEvent::Observed(false)),
            (WindowFullscreenSync::Assumed, None)
        );
        assert_eq!(
            next_state(WindowFullscreenSync::Assumed, SyncEvent::Reconcile { showing: true }),
            (WindowFullscreenSync::Assumed, None)
        );
        assert_eq!(
            next_state(WindowFullscreenSync::Assumed, SyncEvent::Observed(true)),
            (WindowFullscreenSync::Synced(true), None)
        );
    }
}
