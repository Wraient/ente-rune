//! The mock-gallery seed machine: with `--mock-items`, the startup resume's
//! `SignedOut` clears the initial fixture, so the driver restores it on the
//! first `SignedIn` frame. Leaving the signed-in stretch re-arms the restore,
//! so a second sign-in in one session reseeds again instead of loading the
//! engine library. Whether a presented auth state counts as signed in lives in
//! `protocol::seed_signed_in` (the sign-out dialog keeps the old session).

/// Whether the `--mock-items` fixture still needs (re)seeding. The startup resume
/// clears the initial fixture, so the driver restores it on the first `SignedIn`
/// frame; leaving `SignedIn` re-arms, so a second sign-in reseeds again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SeedState {
    /// No `--mock-items`: never reseeds.
    NoSeed,
    /// Waiting for the first `SignedIn` frame to restore `items`.
    AwaitingSignIn { items: usize },
    /// Restored for the current `SignedIn` stretch; leaving it re-arms.
    Seeded { items: usize },
}

/// What can move the seed machine: the presented auth state after a pumped frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SeedEvent {
    /// The session is signed in (fixture restore due) or not (re-arm).
    AuthChanged { signed_in: bool },
}

/// What `seed_step` asks its caller to run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SeedEffect {
    /// Replace the gallery with the deterministic `items` fixture.
    Reseed { items: usize },
}

#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub(crate) fn seed_step(state: &SeedState, event: SeedEvent) -> (SeedState, Vec<SeedEffect>) {
    match (*state, event) {
        (SeedState::NoSeed, SeedEvent::AuthChanged { signed_in: false }) => (SeedState::NoSeed, Vec::new()),
        (SeedState::NoSeed, SeedEvent::AuthChanged { signed_in: true }) => (SeedState::NoSeed, Vec::new()),
        (SeedState::AwaitingSignIn { items }, SeedEvent::AuthChanged { signed_in: false }) => {
            (SeedState::AwaitingSignIn { items }, Vec::new())
        }
        (SeedState::AwaitingSignIn { items }, SeedEvent::AuthChanged { signed_in: true }) => {
            (SeedState::Seeded { items }, vec![SeedEffect::Reseed { items }])
        }
        (SeedState::Seeded { items }, SeedEvent::AuthChanged { signed_in: true }) => {
            (SeedState::Seeded { items }, Vec::new())
        }
        (SeedState::Seeded { items }, SeedEvent::AuthChanged { signed_in: false }) => {
            (SeedState::AwaitingSignIn { items }, Vec::new())
        }
    }
}

#[cfg(test)]
mod seed_tests {
    use super::*;

    /// Every seed state × event pair: `NoSeed` never reseeds, `AwaitingSignIn`
    /// reseeds once on sign-in, `Seeded` stays quiet until sign-out re-arms.
    #[test]
    fn seed_step_covers_every_state_and_event() {
        let signed_out = SeedEvent::AuthChanged { signed_in: false };
        let signed_in = SeedEvent::AuthChanged { signed_in: true };
        // No seed never reseeds, in or out.
        assert_eq!(seed_step(&SeedState::NoSeed, signed_out), (SeedState::NoSeed, vec![]));
        assert_eq!(seed_step(&SeedState::NoSeed, signed_in), (SeedState::NoSeed, vec![]));
        // Waiting arms through sign-out and fires once on sign-in.
        assert_eq!(
            seed_step(&SeedState::AwaitingSignIn { items: 600 }, signed_out),
            (SeedState::AwaitingSignIn { items: 600 }, vec![])
        );
        assert_eq!(
            seed_step(&SeedState::AwaitingSignIn { items: 600 }, signed_in),
            (
                SeedState::Seeded { items: 600 },
                vec![SeedEffect::Reseed { items: 600 }]
            )
        );
        // Seeded stays quiet while signed in and re-arms on sign-out.
        assert_eq!(
            seed_step(&SeedState::Seeded { items: 600 }, signed_in),
            (SeedState::Seeded { items: 600 }, vec![])
        );
        assert_eq!(
            seed_step(&SeedState::Seeded { items: 600 }, signed_out),
            (SeedState::AwaitingSignIn { items: 600 }, vec![])
        );
    }

    /// The sign-out dialog, its progress overlay and the refused-logout notice
    /// count as signed in: only a completed sign-out re-arms the reseed, so
    /// cancelling (or a refused logout that keeps the session) keeps the gallery.
    #[test]
    fn dialog_states_count_as_signed_in() {
        use super::super::protocol::seed_signed_in;
        use ente_feature_auth::{AuthState, SignOutStart, SignedInSession};
        let session = SignedInSession {
            user_id: 1,
            resumed: false,
            storage: None,
        };
        assert!(seed_signed_in(&AuthState::SignedIn(session)));
        assert!(seed_signed_in(&AuthState::SigningOutConfirm(session)));
        assert!(seed_signed_in(&AuthState::SigningOutInProgress(SignOutStart::First(
            session
        ))));
        // A refused logout keeps the old session: reseeding would wipe the grid.
        assert!(seed_signed_in(&AuthState::SignOutNotAdmitted(session)));
        assert!(!seed_signed_in(&AuthState::SignOutFailed));
    }
}
