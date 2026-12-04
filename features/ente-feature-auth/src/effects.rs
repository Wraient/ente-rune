//! Shell effects returned by the auth machine (`docs/design/auth.md` §3, §5).
//!
//! A `Send*` moves its secret out of the view buffer into a zeroizing `AuthCommand` here,
//! before the following `ClearSecrets` wipes the now-empty buffer. Engine requests are
//! queued for the app shell, which owns the engine; `Focus` moves keyboard focus.

use ente_sync::AuthCommand;
use rune::Tx;
use zeroize::Zeroizing;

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
    let queue = |view: &mut LoginView, attempt, deadline_secs, command| {
        view.queue_request(AuthRequest::Auth {
            attempt,
            deadline_secs,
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
                // reason: no recovery field exists until PR 3b.
                Field::RecoveryKey => {}
            },
            AuthEffect::SendLoginStart { attempt, email } => {
                queue(
                    view,
                    attempt,
                    AUTH_REQUEST_DEADLINE_SECS,
                    AuthCommand::LoginStart { email },
                );
            }
            AuthEffect::SendPassword { attempt } => {
                let password = view.take_password();
                queue(
                    view,
                    attempt,
                    AUTH_REQUEST_DEADLINE_SECS,
                    AuthCommand::Password(password),
                );
            }
            AuthEffect::SendCode { attempt } => {
                let code = view.take_code();
                queue(view, attempt, AUTH_REQUEST_DEADLINE_SECS, AuthCommand::Code(code));
            }
            AuthEffect::SendResend { attempt } => {
                queue(view, attempt, AUTH_REQUEST_DEADLINE_SECS, AuthCommand::Resend);
            }
            AuthEffect::SendPollPasskey { attempt, deadline_secs } => {
                queue(view, attempt, deadline_secs, AuthCommand::PollPasskey);
            }
            AuthEffect::RetirePasskeyPoll { attempt } => view.queue_request(AuthRequest::Retire { attempt }),
            // reason: neither deep links nor recovery keys have an input in this slice. The
            // requests are still queued (with an empty zeroizing payload) so a machine path
            // that reaches them receives the engine's typed Unsupported answer instead of a
            // stuck Busy; the engine rejects the command before using the payload.
            AuthEffect::SendPasskeyDeepLink { attempt } => {
                queue(
                    view,
                    attempt,
                    AUTH_REQUEST_DEADLINE_SECS,
                    AuthCommand::PasskeyDeepLink(Zeroizing::new(String::new())),
                );
            }
            AuthEffect::SendStartAccountRecovery { attempt } => {
                queue(
                    view,
                    attempt,
                    AUTH_REQUEST_DEADLINE_SECS,
                    AuthCommand::StartAccountRecovery,
                );
            }
            AuthEffect::SendStartTwoFactorRecovery { attempt, kind: _ } => {
                queue(
                    view,
                    attempt,
                    AUTH_REQUEST_DEADLINE_SECS,
                    AuthCommand::StartTwoFactorRecovery,
                );
            }
            AuthEffect::SendRecovery { attempt, kind: _ } => {
                queue(
                    view,
                    attempt,
                    AUTH_REQUEST_DEADLINE_SECS,
                    AuthCommand::Recovery(Zeroizing::new(String::new())),
                );
            }
            AuthEffect::SendLogout => view.queue_request(AuthRequest::Logout),
            AuthEffect::OpenBrowser { url } => view.queue_request(AuthRequest::OpenBrowser { url }),
            AuthEffect::ArmResendCooldown { timer, secs } => {
                view.queue_request(AuthRequest::ArmResendCooldown { timer, secs });
            }
            AuthEffect::DisarmResendCooldown => view.queue_request(AuthRequest::DisarmResendCooldown),
            AuthEffect::RestartEngine => view.queue_request(AuthRequest::RestartEngine),
            // reason: `Redraw` needs no effect (Rune redraws on the state change) and no
            // deep-link payload buffer exists in this slice.
            AuthEffect::Redraw | AuthEffect::DropDeepLink => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::{AuthState, FlowPurpose};

    #[test]
    fn take_password_moves_the_buffer_and_wipes_the_editor() {
        let mut view = LoginView::new(AuthState::Password {
            email: "fixture@example.com".into(),
        });
        view.set_password("sentinel-password");
        let moved = view.take_password();
        assert_eq!(&*moved, "sentinel-password");
        assert!(view.password_edit().text.is_empty());
        assert_eq!(view.shown(), crate::password::PasswordShown::Hidden);
    }

    #[test]
    fn take_code_moves_the_zeroizing_buffer() {
        let mut view = LoginView::new(AuthState::EmailCode {
            email: "fixture@example.com".into(),
            purpose: FlowPurpose::Login,
            resend: crate::machine::ResendPhase::Ready,
            wrong: 0,
        });
        view.set_code("123456");
        let moved = view.take_code();
        assert_eq!(&*moved, "123456");
        assert!(view.code().is_empty());
    }

    #[test]
    fn auth_events_carry_only_shape_not_secrets() {
        let events = vec![
            AuthEvent::SubmitPassword { non_empty: true },
            AuthEvent::SubmitCode { is_six_digits: true },
            AuthEvent::EditEmail("fixture@example.com".into()),
            AuthEvent::EngineAuthChanged {
                attempt: None,
                state: crate::EngineAuthState::SignedOut,
            },
        ];
        let debug = format!("{events:?}");
        assert!(!debug.contains("sentinel"));
        assert!(!debug.contains("123456"));
    }
}

#[cfg(test)]
mod passkey_redaction_tests {
    use ente_sync::auth::PasskeyUrl;

    use crate::machine::{AuthEffect, FlowPurpose, SecondFactorMethods, SecondFactorOptions};

    #[test]
    fn passkey_targets_are_zeroizing_and_redacted_in_debug() {
        let Some(url) = PasskeyUrl::parse("https://accounts.test/passkeys/verify?s=sentinel-session".into()) else {
            panic!("fixture passkey url");
        };
        let options = SecondFactorOptions {
            email: "fixture@example.com".into(),
            purpose: FlowPurpose::Login,
            factors: SecondFactorMethods::Both {
                passkey_url: url.clone(),
            },
        };
        let options_debug = format!("{options:?}");
        assert!(!options_debug.contains("sentinel-session"), "{options_debug}");
        let effect_debug = format!("{:?}", AuthEffect::OpenBrowser { url });
        assert!(!effect_debug.contains("sentinel-session"), "{effect_debug}");
        assert!(effect_debug.contains("REDACTED"), "{effect_debug}");
    }
}

#[cfg(test)]
mod outbox_bound_tests {
    use crate::error::{AuthError, AuthErrorKind};
    use crate::machine::{AuthEvent, AuthState, FormSnapshot};
    use crate::view::LoginView;

    #[test]
    fn a_primary_chain_never_emits_more_than_one_submit() {
        // The outbox bound follows the transition contract: Retry + at most one submit.
        for state in [
            AuthState::Password {
                email: "fixture@example.com".into(),
            },
            AuthState::Failed {
                error: AuthError::new(AuthErrorKind::IncorrectPassword),
                return_to: Box::new(FormSnapshot::Password {
                    email: "fixture@example.com".into(),
                }),
            },
        ] {
            let mut view = LoginView::new(state);
            let submits = view
                .primary_events()
                .iter()
                .filter(|event| {
                    matches!(
                        event,
                        AuthEvent::SubmitEmail
                            | AuthEvent::SubmitCode { .. }
                            | AuthEvent::SubmitPassword { .. }
                            | AuthEvent::ResendCode
                            | AuthEvent::RecoverAccount
                    )
                })
                .count();
            assert!(submits <= 1);
        }
    }
}
