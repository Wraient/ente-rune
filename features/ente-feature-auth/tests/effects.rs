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

#[test]
fn a_totp_submit_copies_the_code_and_never_debugs_it() {
    use ente_feature_auth::machine::{SecondFactorMethods, SecondFactorOptions};

    let mut view = LoginView::new(AuthState::SecondFactor(SecondFactorOptions {
        email: "fixture@example.com".into(),
        purpose: FlowPurpose::Login,
        factors: SecondFactorMethods::TotpOnly,
    }));
    view.set_code("654321-sentinel");
    // Only digits reach the buffer; the exposed copy is the exact engine payload.
    view.set_code("654321");
    let events = view.primary_events();
    let effects = view.dispatch_all(events.clone());
    assert!(view.retains_code_for_correction());
    assert_eq!(&*view.copy_code(), "654321");
    assert_eq!(view.code().expose(), "654321");
    let debug = format!("{events:?} {effects:?} {:?}", view.auth());
    assert!(!debug.contains("654321"), "{debug}");
}

#[test]
fn the_effect_runner_queues_a_copy_of_the_retained_totp_code() {
    // Drive `run_effects` itself, not just `dispatch_all`: the TOTP branch must copy
    // the zeroizing buffer into `AuthCommand::Code` and leave the original for
    // correction (#65). Mutation: switching the branch to `take_code` fails the
    // retained-code assertion.
    use ente_feature_auth::effects::dispatch_and_run;
    use ente_feature_auth::machine::{SecondFactorMethods, SecondFactorOptions};
    use ente_feature_auth::request::AuthRequest;
    use ente_sync::AuthCommand;

    let mut view = LoginView::new(AuthState::SecondFactor(SecondFactorOptions {
        email: "fixture@example.com".into(),
        purpose: FlowPurpose::Login,
        factors: SecondFactorMethods::TotpOnly,
    }));
    view.set_code("654321");
    let events = view.primary_events();
    dispatch_and_run(&mut view, events, &mut rune::Tx::default());

    let requests = view.take_requests();
    assert_eq!(requests.len(), 1);
    match &requests[0] {
        AuthRequest::Auth {
            command: AuthCommand::Code(code),
            ..
        } => assert_eq!(&**code, "654321"),
        _ => panic!("expected the TOTP code command"),
    }
    assert_eq!(
        view.code().expose(),
        "654321",
        "#65: the effect runner must leave the code in place for correction"
    );
}

#[test]
fn an_email_code_submit_still_takes_the_buffer_out() {
    let mut view = LoginView::new(AuthState::EmailCode {
        email: "fixture@example.com".into(),
        purpose: FlowPurpose::Login,
        resend: ente_feature_auth::machine::ResendPhase::Ready,
        wrong: 0,
    });
    view.set_code("123456");
    assert!(!view.retains_code_for_correction());
    let events = view.primary_events();
    let effects = view.dispatch_all(events);
    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, ente_feature_auth::machine::AuthEffect::ClearSecrets))
    );
}

#[expect(clippy::expect_used)] // reason: constant fixture URL parsed once per test helper; failure is a broken fixture
fn passkey_view() -> LoginView {
    use ente_feature_auth::machine::{PasskeyPhase, SecondFactorMethods, SecondFactorOptions};
    use ente_sync::auth::PasskeyUrl;
    LoginView::new(AuthState::PasskeyWaiting {
        prior: SecondFactorOptions {
            email: "fixture@example.com".into(),
            purpose: FlowPurpose::Login,
            factors: SecondFactorMethods::PasskeyOnly {
                url: PasskeyUrl::parse("https://accounts.test/passkeys/verify?s=fixture".into())
                    .expect("fixture passkey URL"),
            },
        },
        phase: PasskeyPhase::Waiting,
    })
}

#[test]
fn check_status_queues_a_poll_passkey_command_with_the_poll_deadline() {
    // Drive `run_effects` itself: `SendPollPasskey` must become a tagged
    // `AuthCommand::PollPasskey` request carrying the poll deadline, or the
    // manual check never reaches the engine. Mutation: no-op arm fails here.
    use ente_feature_auth::effects::dispatch_and_run;
    use ente_feature_auth::request::AuthRequest;
    use ente_sync::AuthCommand;

    let mut view = passkey_view();
    dispatch_and_run(&mut view, vec![AuthEvent::CheckPasskeyStatus], &mut rune::Tx::default());
    let requests = view.take_requests();
    assert_eq!(requests.len(), 1);
    match &requests[0] {
        AuthRequest::Auth {
            attempt,
            deadline_secs,
            command: AuthCommand::PollPasskey,
        } => {
            assert_eq!(*deadline_secs, ente_feature_auth::PASSKEY_POLL_DEADLINE_SECS);
            assert!(matches!(
                view.auth(),
                AuthState::PasskeyWaiting {
                    phase: ente_feature_auth::machine::PasskeyPhase::Checking { attempt: live, .. },
                    ..
                } if live == attempt
            ));
        }
        _ => panic!("expected the poll passkey command"),
    }
}

#[test]
fn a_deep_link_queues_its_payload_and_leaves_the_buffer_empty() {
    use ente_feature_auth::effects::dispatch_and_run;
    use ente_feature_auth::request::AuthRequest;
    use ente_sync::AuthCommand;

    let mut view = passkey_view();
    view.set_deep_link("ente://app/passkeys/finish?passkeySessionID=sentinel".into());
    dispatch_and_run(
        &mut view,
        vec![AuthEvent::PasskeyDeepLinkArrived],
        &mut rune::Tx::default(),
    );
    let requests = view.take_requests();
    assert_eq!(requests.len(), 1);
    match &requests[0] {
        AuthRequest::Auth {
            command: AuthCommand::PasskeyDeepLink(payload),
            ..
        } => assert_eq!(&**payload, "ente://app/passkeys/finish?passkeySessionID=sentinel"),
        _ => panic!("expected the passkey deep-link command"),
    }
    assert!(!view.has_deep_link(), "the payload moved out before ClearSecrets");
    assert!(matches!(view.auth(), AuthState::Busy { .. }));
}

#[test]
fn an_ignored_deep_link_drops_only_its_payload() {
    use ente_feature_auth::effects::dispatch_and_run;

    let mut view = LoginView::new(AuthState::Password {
        email: "fixture@example.com".into(),
    });
    view.set_password("hunter2-sentinel");
    view.set_deep_link("ente://app/passkeys/finish?s=stale".into());
    let before = view.auth().clone();
    dispatch_and_run(
        &mut view,
        vec![AuthEvent::PasskeyDeepLinkArrived],
        &mut rune::Tx::default(),
    );
    assert_eq!(view.auth(), &before, "an ignored handoff changes no state");
    assert!(!view.has_deep_link(), "only the payload is dropped");
    assert_eq!(
        view.password_edit().text,
        "hunter2-sentinel",
        "typed credentials survive an ignored OS handoff"
    );
    assert!(view.take_requests().is_empty(), "nothing is sent for an ignored link");
}
