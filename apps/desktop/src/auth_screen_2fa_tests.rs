//! TOTP second-factor screen behaviour pins: official copy and footer, disabled
//! Verify below six digits, auto-submit, paste, retained code on error, and the
//! inline `Required` hint on an incomplete `Enter`.

use rune::{Key, KeyEvent};

use crate::auth_screen_tests::{headless_scene_rt, press, texts, type_text};

#[test]
fn a_two_factor_challenge_shows_user_copy_and_change_email_works() {
    let mut rt = headless_scene_rt("auth-two-factor-unsupported");
    assert!(rt.find("auth-password-screen").is_some(), "the password form stays");
    assert!(rt.find("auth-placeholder").is_none(), "no developer placeholder");
    let shown: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(
        shown
            .iter()
            .any(|t| t == "Two-factor sign-in isn't available in this version yet."),
        "the 2FA copy must be user-facing: {shown:?}"
    );
    let (x, y) = rt.find("auth-change-email").expect("change-email link");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(2.0 / 60.0);
    assert!(matches!(rt.state.auth.auth(), ente_feature_auth::AuthState::Email(_)));
}

#[test]
fn two_factor_screen_matches_the_official_totp_form() {
    // `TwoFactorForm.tsx:64-106`: title/subtitle, six boxes, `Verify`, and footer
    // links. `Lost two-factor device` stays inert until recovery (#99).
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

    let before = rt.state.auth.auth().clone();
    press(&mut rt, "auth-lost-device");
    assert_eq!(
        rt.state.auth.auth(),
        &before,
        "the inert lost-device link must not change the form"
    );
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
