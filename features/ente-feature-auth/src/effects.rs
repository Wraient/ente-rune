//! Shell effects: a login `Send*` moves its secret into a zeroizing `AuthCommand` here.

use ente_sync::AuthCommand;
use rune::Tx;

use crate::machine::{AuthEffect, AuthEvent, Field};
use crate::request::{AUTH_REQUEST_DEADLINE_SECS, AuthRequest};
use crate::screen::{CONFIRM_PASSWORD_KEY, EMAIL_KEY, NEW_PASSWORD_KEY, PASSWORD_KEY, RECOVERY_KEY, code_key};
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
                Field::NewPassword => tx.focus(NEW_PASSWORD_KEY, true),
                Field::ConfirmPassword => tx.focus(CONFIRM_PASSWORD_KEY, true),
                Field::RecoveryKey => tx.focus(RECOVERY_KEY, true),
            },
            AuthEffect::SendLoginStart { attempt, email } => queue(view, attempt, AuthCommand::LoginStart { email }),
            AuthEffect::SendStartAccountRecovery { attempt } => {
                queue(view, attempt, AuthCommand::StartAccountRecovery);
            }
            AuthEffect::SendRecovery { attempt, .. } => {
                // reason: like the TOTP code (#65), the recovery key stays in
                // its buffer for correction — official formik retains the value
                // (`RecoveryForm.tsx:80-93`) and a 24-word key must not need
                // retyping after a correctable `Incorrect recovery key`. The
                // engine gets a zeroizing copy; `ClearSecrets` (on leave or
                // sign-in) wipes the view buffer.
                let key = view.copy_recovery_key();
                queue(view, attempt, AuthCommand::Recovery(key));
            }
            AuthEffect::SendPassword { attempt } => {
                let password = view.take_password();
                queue(view, attempt, AuthCommand::Password(password));
            }
            AuthEffect::SendNewPassword { attempt } => {
                // The reset form keeps both typed values so a retryable failure needs no
                // retyping; the command gets a zeroizing copy, and `ClearSecrets` wipes the
                // view buffers on success or any exit.
                let password = view.copy_new_password();
                queue(view, attempt, AuthCommand::ChangePassword(password));
            }
            AuthEffect::SendCode { attempt } => {
                // reason: the TOTP screen keeps its typed code for correction (#65), so
                // the command gets a zeroizing copy; the email-code screen moves its
                // buffer out before `ClearSecrets`.
                let code = if view.retains_code_for_correction() {
                    view.copy_code()
                } else {
                    view.take_code()
                };
                queue(view, attempt, AuthCommand::Code(code));
            }
            AuthEffect::SendResend { attempt } => queue(view, attempt, AuthCommand::Resend),
            AuthEffect::ArmResendCooldown { timer, secs } => {
                view.queue_request(AuthRequest::ArmResendCooldown { timer, secs });
            }
            AuthEffect::DisarmResendCooldown => view.queue_request(AuthRequest::DisarmResendCooldown),
            AuthEffect::RestartEngine => view.queue_request(AuthRequest::RestartEngine),
            AuthEffect::SendLogout => view.queue_request(AuthRequest::Logout),
            AuthEffect::SendStartTwoFactorRecovery { attempt, kind } => {
                // Official `two-factor/recover.tsx:64-90`: fetch the envelope for
                // the active challenge before asking for the key.
                queue(
                    view,
                    attempt,
                    AuthCommand::StartTwoFactorRecovery(crate::link::engine_kind(kind)),
                );
            }
            AuthEffect::OpenBrowser { url } => {
                // Official `shell.openExternal`: shell opens via its `Tx::open_url` boundary.
                view.queue_request(AuthRequest::OpenBrowser { url });
            }
            AuthEffect::SendPollPasskey { attempt, deadline_secs } => {
                view.queue_request(AuthRequest::Auth {
                    attempt,
                    deadline_secs,
                    command: AuthCommand::PollPasskey,
                });
            }
            AuthEffect::SendPasskeyDeepLink { attempt } => {
                // Payload moves out before `ClearSecrets`; backend re-polls server-side.
                let link = view.take_deep_link();
                queue(view, attempt, AuthCommand::PasskeyDeepLink(link));
            }
            AuthEffect::RetirePasskeyPoll { attempt } => {
                view.queue_request(AuthRequest::RetirePasskey { attempt });
            }
            AuthEffect::DropDeepLink => view.clear_deep_link(),
            // reason: retirement moves no form state; Rune redraws.
            AuthEffect::Redraw => {}
        }
    }
}
