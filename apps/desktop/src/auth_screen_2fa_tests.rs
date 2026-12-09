//! TOTP second-factor screen behaviour pins: official copy and footer, disabled
//! Verify below six digits, auto-submit, paste, retained code on error, and the
//! inline `Required` hint on an incomplete `Enter`.

use rune::{Key, KeyEvent};

use crate::auth_screen_tests::{headless_scene_rt, press, texts, type_text};

#[test]
fn passkey_waiting_screen_shows_official_copy_and_change_email_works() {
    // `PasskeyVerificationForm.tsx:29-132`: title, browser-window subtitle, waiting
    // card, Check status primary, reopen secondary, recover/change-email footer.
    let mut rt = headless_scene_rt("auth-passkey-waiting");
    assert!(rt.find("auth-passkey-screen").is_some());
    assert!(rt.find("auth-placeholder").is_none(), "no developer placeholder");
    // The caption claims automatic completion only once the OS scheme claim
    // succeeded; headless claims answer Ok, so pin both outcomes explicitly.
    rt.state.auth.set_deep_link_registered(false);
    rt.invalidate();
    rt.frame(1.0 / 60.0);
    let shown: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(
        shown
            .iter()
            .any(|t| t == "Click Check status after verifying in your browser"),
        "unregistered builds must not promise automatic updates: {shown:?}"
    );
    rt.state.auth.set_deep_link_registered(true);
    rt.invalidate();
    rt.frame(1.0 / 60.0);
    let shown: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    for copy in [
        "Verify your passkey",
        "Waiting for verification...",
        "This page updates on its own",
        "Check status",
        "Open the browser window again",
        "Recover account",
        "Change email",
    ] {
        assert!(shown.iter().any(|t| t == copy), "{copy:?} missing: {shown:?}");
    }
    assert!(
        shown.iter().any(|t| t.contains("user@example.com")),
        "the subtitle names the account: {shown:?}"
    );
    let (x, y) = rt.find("auth-change-email").expect("change-email link");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(2.0 / 60.0);
    // `Change email` is the official logout to the login page (`Restart`):
    // the Escape/`Back` path still stops at the factor choice, this link does not.
    assert!(matches!(rt.state.auth.auth(), ente_feature_auth::AuthState::Email(_)));
}

#[test]
fn passkey_stalled_screen_promotes_reopen_and_checking_disables_actions() {
    // Stalled: caution copy with reopen primary (`PasskeyVerificationForm.tsx:52-57`).
    let rt = headless_scene_rt("auth-passkey-stalled");
    let shown: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(shown.iter().any(|t| t == "Still waiting"), "{shown:?}");
    assert!(
        shown
            .iter()
            .any(|t| t == "The browser window may have been closed before you finished. Open it again to retry."),
        "{shown:?}"
    );
    // Checking: presses emit nothing while the poll is in flight
    // (`PasskeyVerificationForm.tsx:52-57,120-125` disables them).
    let mut rt = headless_scene_rt("auth-passkey-waiting");
    let prior = match rt.state.auth.auth() {
        ente_feature_auth::AuthState::PasskeyWaiting { prior, .. } => prior.clone(),
        other => panic!("expected the waiting screen, got {other:?}"),
    };
    rt.state.auth = ente_feature_auth::LoginView::new(ente_feature_auth::AuthState::PasskeyWaiting {
        prior: prior.clone(),
        phase: ente_feature_auth::PasskeyPhase::Checking {
            attempt: 1,
            deep_link_queued: false,
        },
    });
    rt.invalidate();
    rt.frame(1.0 / 60.0);
    let before = rt.state.auth.auth().clone();
    press(&mut rt, "auth-passkey-reopen");
    assert_eq!(rt.state.auth.auth(), &before, "reopen is inert while checking");
    press(&mut rt, "auth-passkey-check");
    assert_eq!(rt.state.auth.auth(), &before, "a second check is inert while checking");
    // Busy over the waiting snapshot renders the same form, inert.
    rt.state.auth = ente_feature_auth::LoginView::new(ente_feature_auth::AuthState::Busy {
        attempt: 1,
        return_to: Box::new(ente_feature_auth::FormSnapshot::PasskeyWaiting {
            prior,
            phase: ente_feature_auth::PasskeyPhase::Waiting,
        }),
    });
    rt.invalidate();
    rt.frame(1.0 / 60.0);
    assert!(
        rt.find("auth-passkey-screen").is_some(),
        "busy renders the waiting form"
    );
    let before = rt.state.auth.auth().clone();
    press(&mut rt, "auth-passkey-check");
    assert_eq!(rt.state.auth.auth(), &before, "check is inert while busy");
}

#[test]
fn two_factor_screen_matches_the_official_totp_form() {
    // `TwoFactorForm.tsx:64-106`: title/subtitle, six boxes, `Verify`, and footer
    // links. `Lost two-factor device` starts second-factor recovery (#99).
    let mut rt = headless_scene_rt("auth-2fa");
    assert!(rt.find("auth-two-factor-screen").is_some());
    assert!(rt.find("auth-placeholder").is_none());
    let shown = texts(&rt);
    assert!(shown.iter().any(|t| t == "Two-factor"), "{shown:?}");
    assert!(
        shown
            .iter()
            .any(|t| t == "Enter the 6-digit code from your authenticator app."),
        "{shown:?}"
    );
    for index in 0..6 {
        assert!(rt.find(&format!("auth-code-{index}")).is_some());
    }
    assert!(rt.find("auth-lost-device").is_some());
    assert!(rt.find("auth-change-email").is_some());

    // The link sends `RecoverTwoFactor(Totp)`; scene mode has no engine, so the
    // attempt settles terminally over the still-usable TOTP form (issue #28).
    press(&mut rt, "auth-lost-device");
    match rt.state.auth.auth() {
        ente_feature_auth::AuthState::Failed { return_to, .. } => assert!(matches!(
            return_to.as_ref(),
            ente_feature_auth::FormSnapshot::SecondFactor(opts)
                if opts.factors.accepts_code()
        )),
        other => panic!("lost-device must start TOTP recovery, got {other:?}"),
    }
}

#[test]
fn two_factor_verify_needs_six_digits_and_sixth_digit_autosubmits() {
    let mut rt = headless_scene_rt("auth-2fa");
    press(&mut rt, "auth-primary");
    assert!(
        matches!(rt.state.auth.auth(), ente_feature_auth::AuthState::SecondFactor(_)),
        "an incomplete TOTP submit stays on the form: {:?}",
        rt.state.auth.auth()
    );

    type_text(&mut rt, "auth-code-0", "123456");
    rt.frame(5.0 / 60.0);
    rt.frame(6.0 / 60.0);
    // Scene/headless mode has no engine: the submit gets one terminal refusal, and the
    // code it sent stays available for correction (#65).
    assert!(
        matches!(rt.state.auth.auth(), ente_feature_auth::AuthState::Failed { .. }),
        "the sixth digit must auto-submit: {:?}",
        rt.state.auth.auth()
    );
    assert_eq!(rt.state.auth.code().expose(), "123456");
}

#[test]
fn two_factor_incomplete_enter_shows_required_until_the_next_digit() {
    // `TwoFactorForm.tsx:28-32`: Enter on fewer than six digits sets the inline
    // `Required` hint; the next digit clears it and the sixth auto-submits.
    let mut rt = headless_scene_rt("auth-2fa");
    type_text(&mut rt, "auth-code-0", "12345");
    rt.key(KeyEvent::from(Key::Enter));
    rt.frame(5.0 / 60.0);
    rt.frame(6.0 / 60.0);
    assert!(
        matches!(rt.state.auth.auth(), ente_feature_auth::AuthState::SecondFactor(_)),
        "an incomplete TOTP submit stays on the form"
    );
    assert!(texts(&rt).iter().any(|t| t == "Required"), "{:?}", texts(&rt));

    rt.key(KeyEvent::from(Key::Text("6".into())));
    rt.frame(7.0 / 60.0);
    rt.frame(8.0 / 60.0);
    assert!(
        matches!(rt.state.auth.auth(), ente_feature_auth::AuthState::Failed { .. }),
        "the sixth digit must auto-submit: {:?}",
        rt.state.auth.auth()
    );
    assert!(
        !texts(&rt).iter().any(|t| t == "Required"),
        "a complete submit clears the hint: {:?}",
        texts(&rt)
    );
}

#[test]
fn two_factor_six_digits_enable_the_verify_button() {
    // The rendered button is enabled when the box buffer is complete
    // (`TwoFactorForm.tsx:87`), so the production press path submits.
    let mut rt = headless_scene_rt("auth-2fa-filled");
    press(&mut rt, "auth-primary");
    assert!(
        matches!(rt.state.auth.auth(), ente_feature_auth::AuthState::Failed { .. }),
        "six digits must enable Verify: {:?}",
        rt.state.auth.auth()
    );
}

#[test]
fn two_factor_paste_autosubmits_a_six_digit_code() {
    // The card root handles command-paste; the TOTP boxes take the same path as OTT.
    let mut rt = headless_scene_rt("auth-2fa");
    rt.paste("654321");
    rt.frame(2.0 / 60.0);
    rt.frame(3.0 / 60.0);
    assert!(matches!(
        rt.state.auth.auth(),
        ente_feature_auth::AuthState::Failed { .. }
    ));
    assert_eq!(rt.state.auth.code().expose(), "654321");
}

#[test]
fn two_factor_error_shows_official_copy_and_keeps_the_code() {
    let mut rt = headless_scene_rt("auth-2fa-error");
    let shown = texts(&rt);
    assert!(
        shown.iter().any(|t| t == "Incorrect code"),
        "official wrong-code copy: {shown:?}"
    );
    assert_eq!(rt.state.auth.code().expose(), "123456");
    // Editing a digit dismisses the stale server copy but keeps the corrected code.
    type_text(&mut rt, "auth-code-5", "7");
    let shown = texts(&rt);
    assert!(
        !shown.iter().any(|t| t == "Incorrect code"),
        "editing must dismiss the error: {shown:?}"
    );
    assert_eq!(rt.state.auth.code().expose(), "123457");
}

#[test]
fn two_factor_submitting_scene_keeps_the_digits_visible() {
    let rt = headless_scene_rt("auth-2fa-busy");
    assert!(rt.find("auth-two-factor-screen").is_some());
    assert_eq!(rt.state.auth.code().expose(), "123456");
    // The buffer alone does not prove the busy boxes still draw the digits; each
    // box must contain a text element with its digit.
    let elements = rt.elements();
    for (index, digit) in "123456".chars().enumerate() {
        let key = format!("auth-code-{index}");
        let otp_box = elements
            .iter()
            .find(|e| e.key.as_deref() == Some(key.as_str()))
            .unwrap_or_else(|| panic!("{key} missing"));
        let digit = digit.to_string();
        let shown = elements.iter().any(|e| {
            e.text.as_deref() == Some(digit.as_str())
                && e.rect[0] >= otp_box.rect[0] - 0.5
                && e.rect[1] >= otp_box.rect[1] - 0.5
                && e.rect[0] + e.rect[2] <= otp_box.rect[0] + otp_box.rect[2] + 0.5
                && e.rect[1] + e.rect[3] <= otp_box.rect[1] + otp_box.rect[3] + 0.5
        });
        assert!(shown, "busy box {index} must render {digit}");
    }
}

#[test]
fn passkey_failed_screen_keeps_its_actions() {
    // A retryable failure over the waiting form renders the same screen with its
    // actions present (`PasskeyVerificationForm` footer parity in every state);
    // the press chain (`Retry` first) is pinned at the machine level.
    let mut rt = headless_scene_rt("auth-passkey-waiting");
    let prior = match rt.state.auth.auth() {
        ente_feature_auth::AuthState::PasskeyWaiting { prior, .. } => prior.clone(),
        other => panic!("expected the waiting screen, got {other:?}"),
    };
    rt.state.auth = ente_feature_auth::LoginView::new(ente_feature_auth::AuthState::Failed {
        error: ente_feature_auth::AuthError::new(ente_feature_auth::AuthErrorKind::NetworkUnavailable),
        return_to: Box::new(ente_feature_auth::FormSnapshot::PasskeyWaiting {
            prior,
            phase: ente_feature_auth::PasskeyPhase::Waiting,
        }),
    });
    rt.invalidate();
    rt.frame(1.0 / 60.0);
    assert!(rt.find("auth-passkey-check").is_some(), "check survives the failure");
    assert!(rt.find("auth-passkey-reopen").is_some(), "reopen survives the failure");
    assert!(
        rt.find("auth-passkey-recover").is_some(),
        "recover survives the failure"
    );
    let shown: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(
        shown
            .iter()
            .any(|t| t == "Couldn't connect. Check your connection and try again."),
        "the failure copy shows: {shown:?}"
    );
    // Pressing Check chains `Retry` first: the check reaches the fixture engine
    // refusal and settles `Failed(Transient)` over the waiting snapshot. Without
    // the chain the press is ignored on `Failed` and the kind never changes.
    press(&mut rt, "auth-passkey-check");
    match rt.state.auth.auth() {
        ente_feature_auth::AuthState::Failed { error, return_to } => {
            assert_eq!(error.kind(), ente_feature_auth::AuthErrorKind::Transient);
            assert!(matches!(
                return_to.as_ref(),
                ente_feature_auth::FormSnapshot::PasskeyWaiting { .. }
            ));
        }
        other => panic!("check press must chain Retry into a poll, got {other:?}"),
    }
    // Reopen chains the same way and lands back on the waiting form with the
    // browser opened.
    press(&mut rt, "auth-passkey-reopen");
    assert!(matches!(
        rt.state.auth.auth(),
        ente_feature_auth::AuthState::PasskeyWaiting {
            phase: ente_feature_auth::PasskeyPhase::Waiting,
            ..
        }
    ));
    let urls = rt.take_url_requests();
    assert!(
        urls.iter().any(|u| u.contains("passkeySessionID=fixture-scene")),
        "reopen after Retry opens the browser: {urls:?}"
    );
}

#[test]
fn enter_on_passkey_waiting_checks_status_not_reopen() {
    // Return activates the default button. The secondary must never be default:
    // Enter checks status (fixture refusal settles Transient), it does not open
    // another browser window (`PasskeyVerificationForm.tsx:52-57` primary Check).
    let mut rt = headless_scene_rt("auth-passkey-waiting");
    assert!(rt.take_url_requests().is_empty());
    rt.key(KeyEvent::from(Key::Enter));
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.take_url_requests().is_empty(),
        "Return reopened the browser window instead of checking status"
    );
    assert!(matches!(
        rt.state.auth.auth(),
        ente_feature_auth::AuthState::Failed { error, .. }
        if error.kind() == ente_feature_auth::AuthErrorKind::Transient
    ));
}

#[test]
fn passkey_only_second_factor_shows_the_passkey_recovery_link() {
    // The passkey-only `SecondFactor` screen (Back from waiting) uses the passkey
    // page's copy and action (`PasskeyVerificationForm.tsx:120-125`); the TOTP
    // link would be rejected by the machine.
    let mut rt = headless_scene_rt("auth-passkey-only");
    let shown = texts(&rt);
    assert!(shown.iter().any(|t| t == "Recover account"), "{shown:?}");
    assert!(shown.iter().all(|t| t != "Lost two-factor device"), "{shown:?}");
    press(&mut rt, "auth-lost-device");
    match rt.state.auth.auth() {
        ente_feature_auth::AuthState::Failed { return_to, .. } => assert!(matches!(
            return_to.as_ref(),
            ente_feature_auth::FormSnapshot::SecondFactor(opts) if opts.factors.passkey_target().is_some()
        )),
        other => panic!("the passkey recovery link must send a command, got {other:?}"),
    }
}
