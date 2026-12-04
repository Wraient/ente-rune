//! Shell effects returned by the auth machine for the boot/resume slice.
//!
//! Interactive engine commands arrive in the next slice. Until then every `Send*` is
//! answered immediately as the terminal, non-retryable `Unsupported`, so a fresh-login
//! submission leaves `Busy`/resend `Sending` visibly instead of waiting forever. `RestartEngine`
//! is the only app-bound request.

use rune::Tx;

use crate::error::{AuthError, AuthErrorKind};
use crate::machine::{AuthEffect, AuthEvent, Field};
use crate::request::AuthRequest;
use crate::screen::{EMAIL_KEY, PASSWORD_KEY, code_key};
use crate::view::LoginView;

/// Dispatch `events` through the view and run the returned effects in order. Public for the
/// app's engine-answer pump; input callbacks use the same path through `screen::run`.
pub fn dispatch_and_run(view: &mut LoginView, events: Vec<AuthEvent>, tx: &mut Tx) {
    let pending = view.dispatch_all(events);
    run_effects(view, pending, tx);
}

/// Run effects returned by [`LoginView::dispatch`]. `ClearSecrets` empties the buffers,
/// `Focus` moves keyboard focus, `RestartEngine` is queued for the app, and every send is
/// terminal `Unsupported` until the interactive slice lands.
pub(crate) fn run_effects(view: &mut LoginView, pending: Vec<AuthEffect>, tx: &mut Tx) {
    for effect in pending {
        match effect {
            AuthEffect::ClearSecrets => view.clear_secrets(),
            AuthEffect::Focus(field) => match field {
                Field::Email => tx.focus(EMAIL_KEY, true),
                Field::Code => tx.focus(code_key(view.code_focus_box()), true),
                Field::Password => tx.focus(PASSWORD_KEY, true),
                // reason: no recovery field exists until PR 3b.
                Field::RecoveryKey => {}
            },
            AuthEffect::SendLoginStart { attempt, .. }
            | AuthEffect::SendPassword { attempt }
            | AuthEffect::SendCode { attempt }
            | AuthEffect::SendResend { attempt }
            | AuthEffect::SendPollPasskey { attempt, .. }
            | AuthEffect::SendPasskeyDeepLink { attempt }
            | AuthEffect::SendStartAccountRecovery { attempt }
            | AuthEffect::SendStartTwoFactorRecovery { attempt, .. }
            | AuthEffect::SendRecovery { attempt, .. } => terminate(view, Some(attempt), tx),
            // reason: no sign-out UI in this slice; a stray legacy logout has no engine
            // command yet, and `SigningOutInProgress` is not reachable from a control.
            AuthEffect::SendLogout => terminate(view, None, tx),
            AuthEffect::RestartEngine => view.queue_request(AuthRequest::RestartEngine),
            // reason: browser handoff, resend timers and deep-link payloads belong to the
            // interactive slice; `Redraw` needs nothing (Rune redraws on state change).
            AuthEffect::OpenBrowser { .. }
            | AuthEffect::RetirePasskeyPoll { .. }
            | AuthEffect::ArmResendCooldown { .. }
            | AuthEffect::DisarmResendCooldown
            | AuthEffect::Redraw
            | AuthEffect::DropDeepLink => {}
        }
    }
}

/// One terminal answer for an attempt this slice cannot execute.
fn terminate(view: &mut LoginView, attempt: Option<u64>, tx: &mut Tx) {
    let pending = view.dispatch_all(vec![AuthEvent::EngineError {
        attempt,
        error: AuthError::new(AuthErrorKind::Unsupported),
    }]);
    run_effects(view, pending, tx);
}
