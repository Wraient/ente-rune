//! Effect-queue behaviour: the password/code buffers move into the command before the
//! following `ClearSecrets`, events never carry secrets, and one primary chain emits at
//! most one submit. These are integration tests of the public view API.

#![forbid(unsafe_code)]

use ente_feature_auth::LoginView;
use ente_feature_auth::machine::{AuthEvent, AuthState, FlowPurpose};

#[test]
fn take_password_moves_the_buffer_and_wipes_the_editor() {
    let mut view = LoginView::new(AuthState::Password {
        email: "fixture@example.com".into(),
    });
    view.set_password("sentinel-password");
    let moved = view.take_password();
    assert_eq!(&*moved, "sentinel-password");
    assert!(view.password_edit().text.is_empty());
    assert_eq!(view.shown(), ente_feature_auth::PasswordShown::Hidden);
}

#[test]
fn take_code_moves_the_zeroizing_buffer() {
    let mut view = LoginView::new(AuthState::EmailCode {
        email: "fixture@example.com".into(),
        purpose: FlowPurpose::Login,
        resend: ente_feature_auth::machine::ResendPhase::Ready,
        wrong: 0,
    });
    view.set_code("123456");
    let moved = view.take_code();
    assert_eq!(&*moved, "123456");
    assert!(view.code().is_empty());
}

#[test]
fn a_real_password_submit_never_debugs_the_sentinel() {
    // Drive the machine's submit event, not a synthetic event list: the password stays in
    // the view's secure buffer and must not appear in the resulting events or effects.
    let mut view = LoginView::new(AuthState::Password {
        email: "fixture@example.com".into(),
    });
    view.set_password("sentinel-hunter2");
    let events = vec![AuthEvent::SubmitPassword { non_empty: true }];
    let effects = view.dispatch_all(events.clone());
    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, ente_feature_auth::machine::AuthEffect::SendPassword { .. }))
    );
    let debug = format!("{events:?} {effects:?}");
    assert!(!debug.contains("sentinel-hunter2"), "{debug}");
}

#[test]
fn passkey_targets_are_zeroizing_and_redacted_in_debug() {
    use ente_feature_auth::machine::{AuthEffect, SecondFactorMethods, SecondFactorOptions};
    use ente_sync::auth::PasskeyUrl;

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

#[test]
fn a_primary_chain_never_emits_more_than_one_submit() {
    use ente_feature_auth::error::{AuthError, AuthErrorKind};
    use ente_feature_auth::machine::FormSnapshot;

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
