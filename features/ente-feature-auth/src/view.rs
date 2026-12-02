//! The login screens' view state over the auth machine (`docs/design/auth.md` §4).
//!
//! `LoginView` owns the [`AuthState`]. The typed buffers land with their screens —
//! the OTP digits and the password live in shell-owned [`Secret`](crate::secret::Secret)s
//! in PR B/C — so this shell only maps `Esc` to [`AuthEvent::Back`] and runs
//! [`step`](crate::step) through [`LoginView::dispatch`], which consumes `Redraw`
//! (Rune redraws on the state change) and returns the rest for the wiring shell to
//! execute (`Focus` now, engine commands in the wiring PR).

use crate::machine::{AuthEffect, AuthEvent, AuthState};

/// OTP length (`VerifyEmailForm.tsx:32-36`, `/^\d{6}$/`).
pub const CODE_LEN: usize = 6;

/// The login screens' view state: machine state; secret buffers arrive with the
/// email/code (PR B) and password (PR C) screens.
pub struct LoginView {
    auth: AuthState,
}

impl LoginView {
    /// A view over any machine state.
    #[must_use]
    pub fn new(auth: AuthState) -> Self {
        Self { auth }
    }

    #[must_use]
    pub fn auth(&self) -> &AuthState {
        &self.auth
    }

    /// `Back` for `Esc` (`docs/design/auth.md` §4); the machine ignores it where it
    /// does not apply.
    #[must_use]
    pub fn back_event(&self) -> AuthEvent {
        AuthEvent::Back
    }

    /// Run one machine transition and return the shell effects in order. Only `Redraw`
    /// is consumed here (Rune redraws on the state change); everything else runs in
    /// the shell (`screen::run`).
    pub fn dispatch(&mut self, event: AuthEvent) -> Vec<AuthEffect> {
        let mut pending = Vec::new();
        for effect in crate::step::step(&mut self.auth, event) {
            if !matches!(effect, AuthEffect::Redraw) {
                pending.push(effect);
            }
        }
        pending
    }

    /// [`dispatch`](Self::dispatch) several events in order, concatenating effects.
    pub fn dispatch_all(&mut self, events: Vec<AuthEvent>) -> Vec<AuthEffect> {
        let mut pending = Vec::new();
        for event in events {
            pending.extend(self.dispatch(event));
        }
        pending
    }
}

impl Default for LoginView {
    fn default() -> Self {
        Self::new(AuthState::Booting)
    }
}
