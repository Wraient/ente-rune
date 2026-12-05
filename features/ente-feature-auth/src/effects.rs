//! Shell effects returned by the auth machine (`docs/design/auth.md` §3, §5).
//!
//! An interactive-login `Send*` moves its secret into a zeroizing `AuthCommand` here,
//! before `ClearSecrets` wipes the buffer; engine requests are queued for the app shell.

use ente_sync::AuthCommand;
use rune::Tx;

use crate::machine::{AuthEffect, AuthEvent, Field};
use crate::request::{AUTH_REQUEST_DEADLINE_SECS, AuthRequest};
use crate::screen::{EMAIL_KEY, PASSWORD_KEY, code_key};
use crate::view::LoginView;
/// Dispatch `events` through the view and run the returned effects in order. Public for the
/// app's engine-answer pump; input callbacks use the same path through `screen::run`.
pub fn dispatch_and_run(view: &mut LoginView, events: Vec<AuthEvent>, tx: &mut Tx) {
    let pending = view.dispatch_all(events);
    run_effects(view, pending, tx);
}

/// Run effects returned by [`LoginView::dispatch`]: `ClearSecrets` empties the buffers only
/// after any earlier secret-consuming send has read them, `Focus` moves keyboard focus, and
/// engine-bound effects are queued for the app shell.
pub(crate) fn run_effects(view: &mut LoginView, pending: Vec<AuthEffect>, tx: &mut Tx) {
    let queue = |view: &mut LoginView, attempt, command| {
        view.queue_request(AuthRequest::Auth {
            attempt,
            deadline_secs: AUTH_REQUEST_DEADLINE_SECS,
            command,
        });
    };
    for effect in pending {
        match effect {
            AuthEffect::ClearSecrets => view.clear_secrets(),
            AuthEffect::Focus(field) => match field {
                Field::Email => tx.focus(EMAIL_KEY, true),
                Field::Code => tx.focus(code_key(view.code_focus_box()), true),
                Field::Password => tx.focus(PASSWORD_KEY, true),
                // reason: no recovery field exists until the recovery slice.
                Field::RecoveryKey => {}
            },
            AuthEffect::SendLoginStart { attempt, email } => queue(view, attempt, AuthCommand::LoginStart { email }),
            AuthEffect::SendPassword { attempt } => {
                let password = view.take_password();
                queue(view, attempt, AuthCommand::Password(password));
            }
            AuthEffect::SendCode { attempt } => {
                let code = view.take_code();
                queue(view, attempt, AuthCommand::Code(code));
            }
            AuthEffect::SendResend { attempt } => queue(view, attempt, AuthCommand::Resend),
            AuthEffect::ArmResendCooldown { timer, secs } => {
                view.queue_request(AuthRequest::ArmResendCooldown { timer, secs });
            }
            AuthEffect::DisarmResendCooldown => view.queue_request(AuthRequest::DisarmResendCooldown),
            AuthEffect::RestartEngine => view.queue_request(AuthRequest::RestartEngine),
            // The reachable Forgot password action settles its attempt terminally.
            AuthEffect::SendStartAccountRecovery { attempt } => {
                view.queue_request(AuthRequest::Unsupported { attempt });
            }
            // reason: passkey/recovery/second-factor and sign-out effects have no reachable
            // control; retirement moves no form state; `Redraw` needs no effect.
            AuthEffect::SendPollPasskey { .. }
            | AuthEffect::SendPasskeyDeepLink { .. }
            | AuthEffect::SendStartTwoFactorRecovery { .. }
            | AuthEffect::SendRecovery { .. }
            | AuthEffect::RetirePasskeyPoll { .. }
            | AuthEffect::SendLogout
            | AuthEffect::OpenBrowser { .. }
            | AuthEffect::Redraw
            | AuthEffect::DropDeepLink => {}
        }
    }
}
