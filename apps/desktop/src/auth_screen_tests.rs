//! Auth screen behaviour pins: footer links survive errors, incomplete submits
//! show `Required`, pastes submit, and disabled links emit nothing. Each drives
//! the production press/paste/key path through a headless runtime.

use super::*;
use rune::{Env, Key, KeyEvent};

pub(crate) fn headless_scene_rt(scene: &str) -> rune::Runtime<State> {
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = app(&Options {
        rune: vec!["--scene".into(), scene.into(), "--snap".into(), "out.png".into()],
        ..Options::default()
    })
    .headless_runtime(space::WINDOW, env);
    let (_, apply_scene) = spec()
        .scenes
        .iter()
        .find(|(name, _)| *name == scene)
        .unwrap_or_else(|| panic!("{scene} scene"));
    apply_scene(&mut rt.state);
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    rt
}

#[test]
fn failed_code_screen_keeps_footer_links() {
    // The footer links render in every mode (`VerifyEmailForm.tsx:101-111`):
    // a server error must not hide Resend / Change email.
    let rt = headless_scene_rt("auth-code-error");
    assert!(rt.find("auth-code-screen").is_some());
    assert!(rt.find("auth-error").is_some());
    assert!(rt.find("auth-resend").is_some(), "resend link must survive the error");
    assert!(
        rt.find("auth-change-email").is_some(),
        "change-email link must survive the error"
    );
}

#[test]
fn incomplete_code_submit_shows_required() {
    // Pressing Verify with an incomplete code arms the inline hint through the
    // production press path (`VerifyEmailForm.tsx:32-36` shows `Required`).
    let mut rt = headless_scene_rt("auth-code");
    let (x, y) = rt.find("auth-primary").expect("verify button");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(2.0 / 60.0);
    rt.frame(3.0 / 60.0);
    assert!(
        matches!(rt.state.auth.auth(), ente_feature_auth::AuthState::EmailCode { .. }),
        "incomplete submit stays on the code form"
    );
    let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(texts.iter().any(|t| t == "Required"), "{texts:?}");
}

#[test]
fn pasting_a_full_code_on_the_auth_screen_submits_it() {
    // Cmd/Ctrl+V reaches the OTP boxes through the card root's `on_paste`
    // (command chords never reach a box's `on_key`); a completing paste
    // auto-submits (`VerifyEmailForm.tsx:47-57`).
    let mut rt = headless_scene_rt("auth-code");
    rt.paste("123456");
    rt.frame(2.0 / 60.0);
    rt.frame(3.0 / 60.0);
    // Scene/headless mode has no engine, so the submit receives one terminal
    // refusal instead of staying Busy forever (issue #28 wiring contract).
    assert!(matches!(
        rt.state.auth.auth(),
        ente_feature_auth::AuthState::Failed { .. }
    ));
}

#[test]
fn failed_change_email_reaches_email_entry_in_one_click() {
    // The production link path: one click on Change email from the failed code
    // screen lands on email entry (not back on the code form).
    let mut rt = headless_scene_rt("auth-code-error");
    let (x, y) = rt.find("auth-change-email").expect("change-email link");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(2.0 / 60.0);
    match rt.state.auth.auth() {
        ente_feature_auth::AuthState::Email(field) => assert_eq!(field.text, "user@example.com"),
        other => panic!("change-email must return to Email, got {other:?}"),
    }
}

#[test]
fn cooldown_resend_press_does_nothing() {
    // The Sent!/cooldown link is disabled (`resend !== "enable"`): pressing it
    // emits nothing and the cooldown survives.
    let mut rt = headless_scene_rt("auth-code-cooldown");
    let (x, y) = rt.find("auth-resend").expect("resend link");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(2.0 / 60.0);
    assert!(
        matches!(
            rt.state.auth.auth(),
            ente_feature_auth::AuthState::EmailCode {
                resend: ente_feature_auth::ResendPhase::Cooldown { .. },
                ..
            }
        ),
        "disabled resend must leave the cooldown alone"
    );
}

#[test]
fn forgot_password_starts_account_recovery() {
    // Forgot password now sends a real `StartAccountRecovery` command (#99):
    // the press leaves the password screen for `Busy`, and the scene/headless
    // mode (no engine) settles the attempt terminally instead of staying busy
    // (issue #28 wiring contract). The password form is kept so the user can
    // retry; the email is never reset.
    let mut rt = headless_scene_rt("auth-password");
    let (x, y) = rt.find("auth-recover").expect("forgot-password link");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(2.0 / 60.0);
    rt.frame(3.0 / 60.0);
    match rt.state.auth.auth() {
        ente_feature_auth::AuthState::Failed { error, return_to } => {
            assert_eq!(error.kind(), ente_feature_auth::AuthErrorKind::Transient);
            assert!(error.retryable());
            assert!(matches!(
                return_to.as_ref(),
                ente_feature_auth::FormSnapshot::Password { email }
                    if email == "user@example.com"
            ));
        }
        other => panic!("forgot password must settle terminally in scene mode, got {other:?}"),
    }
    assert!(rt.find("auth-password-screen").is_some(), "the password form must stay");
    assert!(rt.find("auth-email-screen").is_none(), "the email must not reset");
    // The restored form is usable: pressing Sign in returns to Password (Retry) rather
    // than silently doing nothing or restarting at email.
    let (x, y) = rt.find("auth-primary").expect("password Sign in button");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(2.0 / 60.0);
    assert!(matches!(
        rt.state.auth.auth(),
        ente_feature_auth::AuthState::Password { .. }
    ));
}

/// Rendered texts of every element, for asserting hints appear and clear.
/// Elements playing their exit transition are gone for lookups (`find`
/// treats them as gone), so they are excluded too.
pub(crate) fn texts(rt: &rune::Runtime<State>) -> Vec<String> {
    rt.elements()
        .into_iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| e.text)
        .collect()
}

pub(crate) fn press(rt: &mut rune::Runtime<State>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("{key}"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(2.0 / 60.0);
    rt.frame(3.0 / 60.0);
}

pub(crate) fn type_text(rt: &mut rune::Runtime<State>, field: &str, text: &str) {
    // Focus the field with a click, then type through the production key path.
    let (x, y) = rt.find(field).unwrap_or_else(|| panic!("{field}"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(2.0 / 60.0);
    for c in text.chars() {
        rt.key(KeyEvent::from(Key::Text(c.to_string())));
    }
    rt.frame(3.0 / 60.0);
    rt.frame(4.0 / 60.0);
}

#[test]
fn empty_submit_then_typing_clears_required() {
    // Submitting the empty email shows `Required`; typing a valid address
    // through the production key path clears it without another submit.
    let mut rt = headless_scene_rt("auth-email");
    press(&mut rt, "auth-primary");
    assert!(texts(&rt).iter().any(|t| t == "Required"), "{:?}", texts(&rt));
    type_text(&mut rt, "auth-email", "user@example.com");
    assert!(
        !texts(&rt).iter().any(|t| t == "Required"),
        "typing must clear Required: {:?}",
        texts(&rt)
    );
}

#[test]
fn back_from_code_scene_keeps_the_typed_email_visible() {
    // The code scenes seed the email editor with the address typed before
    // submit, so an interactive `Back` (Esc) shows the address instead of a
    // blank field.
    let mut rt = headless_scene_rt("auth-code");
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(2.0 / 60.0);
    rt.frame(3.0 / 60.0);
    match rt.state.auth.auth() {
        ente_feature_auth::AuthState::Email(field) => assert_eq!(field.text, "user@example.com"),
        other => panic!("Esc on the code screen must return to Email, got {other:?}"),
    }
    assert_eq!(rt.state.auth.email_edit().text, "user@example.com");
    assert!(texts(&rt).iter().any(|t| t == "user@example.com"), "{:?}", texts(&rt));
}

#[test]
fn incomplete_submit_then_digit_clears_required() {
    // Submitting the empty code shows `Required`; typing one digit through
    // the production key path clears it without submitting.
    let mut rt = headless_scene_rt("auth-code");
    press(&mut rt, "auth-primary");
    assert!(texts(&rt).iter().any(|t| t == "Required"), "{:?}", texts(&rt));
    type_text(&mut rt, "auth-code-0", "1");
    assert!(
        !texts(&rt).iter().any(|t| t == "Required"),
        "typing must clear Required: {:?}",
        texts(&rt)
    );
}

#[test]
fn failed_password_screen_keeps_footer_links_and_sign_in_label() {
    // Footer links survive the error (`CredentialsForm.tsx:36-43`); the button
    // keeps `Sign in` with the error under the field.
    let rt = headless_scene_rt("auth-password-error");
    assert!(rt.find("auth-password-screen").is_some());
    assert!(rt.find("auth-error").is_some());
    assert!(rt.find("auth-recover").is_some(), "forgot link must survive the error");
    assert!(
        rt.find("auth-change-email").is_some(),
        "change-email must survive the error"
    );
    assert!(texts(&rt).iter().any(|t| t == "Sign in"), "{:?}", texts(&rt));
}

#[test]
fn empty_password_submit_shows_required() {
    // Pressing Sign in empty arms the inline hint through the production press
    // path (`VerifyMasterPasswordForm.tsx:56-58`).
    let mut rt = headless_scene_rt("auth-password");
    press(&mut rt, "auth-primary");
    assert!(texts(&rt).iter().any(|t| t == "Required"), "{:?}", texts(&rt));
}

#[test]
fn typing_a_password_clears_required() {
    let mut rt = headless_scene_rt("auth-password");
    press(&mut rt, "auth-primary");
    assert!(texts(&rt).iter().any(|t| t == "Required"), "{:?}", texts(&rt));
    type_text(&mut rt, "auth-password", "hunter2");
    assert!(!texts(&rt).iter().any(|t| t == "Required"), "{:?}", texts(&rt));
}

#[test]
fn pasting_into_the_password_field_inserts_it() {
    // Cmd/Ctrl+V reaches the focused secure field natively; the card root's
    // `on_paste` only serves the OTP boxes, so the paste lands exactly once.
    let mut rt = headless_scene_rt("auth-password");
    let (x, y) = rt.find("auth-password").expect("password field");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(2.0 / 60.0);
    rt.paste("hunter2-hunter2");
    rt.frame(2.0 / 60.0);
    rt.frame(3.0 / 60.0);
    assert_eq!(rt.state.auth.password_edit().text, "hunter2-hunter2");
}

/// Pasting through the secure field keeps word characters verbatim — including
/// non-ASCII from a password manager — while single-line sanitization strips
/// control characters, and the paste lands in the focused field, not the boxes.
#[test]
fn pasting_a_password_keeps_word_chars_and_strips_controls() {
    let mut rt = headless_scene_rt("auth-password");
    let (x, y) = rt.find("auth-password").expect("password field");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(2.0 / 60.0);
    rt.paste("pâss\twörd\n");
    rt.frame(2.0 / 60.0);
    rt.frame(3.0 / 60.0);
    assert_eq!(rt.state.auth.password_edit().text, "pâsswörd");
}

/// `Enter` in the password field submits through the same chain as `Sign in`:
/// empty arms `Required` without sending, non-empty sends.
#[test]
fn enter_in_the_password_field_submits() {
    let mut rt = headless_scene_rt("auth-password");
    let (x, y) = rt.find("auth-password").expect("password field");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(2.0 / 60.0);
    rt.key(KeyEvent::from(Key::Enter));
    rt.frame(3.0 / 60.0);
    rt.frame(4.0 / 60.0);
    assert!(texts(&rt).iter().any(|t| t == "Required"), "{:?}", texts(&rt));
    assert!(
        matches!(rt.state.auth.auth(), ente_feature_auth::AuthState::Password { .. }),
        "empty Enter must not send: {:?}",
        rt.state.auth.auth()
    );

    let mut rt = headless_scene_rt("auth-password");
    rt.state.auth.set_password("hunter2");
    let (x, y) = rt.find("auth-password").expect("password field");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(2.0 / 60.0);
    rt.key(KeyEvent::from(Key::Enter));
    rt.frame(3.0 / 60.0);
    rt.frame(4.0 / 60.0);
    assert!(
        matches!(rt.state.auth.auth(), ente_feature_auth::AuthState::Failed { .. }),
        "non-empty Enter must send: {:?}",
        rt.state.auth.auth()
    );
}

/// Clearing the password after an edit keeps the hint clear until the next
/// submit: the buffer empties without re-arming `Required`.
#[test]
fn deleting_the_password_keeps_the_hint_clear() {
    let mut rt = headless_scene_rt("auth-password");
    press(&mut rt, "auth-primary");
    assert!(texts(&rt).iter().any(|t| t == "Required"), "{:?}", texts(&rt));
    type_text(&mut rt, "auth-password", "a");
    assert!(!texts(&rt).iter().any(|t| t == "Required"), "{:?}", texts(&rt));
    rt.key(KeyEvent::from(Key::Backspace));
    rt.frame(3.0 / 60.0);
    rt.frame(4.0 / 60.0);
    assert!(rt.state.auth.password_edit().text.is_empty());
    assert!(!texts(&rt).iter().any(|t| t == "Required"), "{:?}", texts(&rt));
}

#[test]
fn password_toggle_flips_through_the_production_press() {
    let mut rt = headless_scene_rt("auth-password");
    assert_eq!(rt.state.auth.shown(), ente_feature_auth::PasswordShown::Hidden);
    press(&mut rt, "auth-password-toggle");
    assert_eq!(rt.state.auth.shown(), ente_feature_auth::PasswordShown::Shown);
    press(&mut rt, "auth-password-toggle");
    assert_eq!(rt.state.auth.shown(), ente_feature_auth::PasswordShown::Hidden);
}

#[test]
fn failed_password_change_email_reaches_email_entry() {
    let mut rt = headless_scene_rt("auth-password-error");
    press(&mut rt, "auth-change-email");
    match rt.state.auth.auth() {
        ente_feature_auth::AuthState::Email(field) => assert_eq!(field.text, "user@example.com"),
        other => panic!("change-email must return to Email, got {other:?}"),
    }
}

/// The password never reaches the accessibility tree, hidden or shown: the
/// secure field publishes no text, so `rt.elements()` cannot leak it onto the
/// session bus (`Secure` in `rune/src/el/input.rs:343` omits a11y text).
#[test]
fn revealed_password_never_reaches_the_accessibility_tree() {
    for scene in ["auth-password", "auth-password-shown"] {
        let mut rt = headless_scene_rt(scene);
        if scene == "auth-password" {
            // The shared fixture starts empty; populate the hidden buffer here
            // so this iteration can detect a disclosure (the fixture itself
            // stays empty for the hint/paste/Enter tests).
            rt.state.auth.set_password("hunter2-hunter2");
            rt.frame(2.0 / 60.0);
            rt.frame(3.0 / 60.0);
        }
        let visible = texts(&rt);
        assert!(
            !visible.iter().any(|t| t.contains("hunter2")),
            "{scene} leaks the password to the a11y tree: {visible:?}"
        );
    }
}

/// The field is authored secure and takes secure keyboard focus: `El::secure`
/// sets the a11y secure flag and Rune enables OS secure-keyboard mode while it
/// holds focus (`rt.has_secure_focus`).
#[test]
fn password_field_is_secure_and_takes_secure_focus() {
    let mut rt = headless_scene_rt("auth-password");
    let info = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("auth-password"))
        .expect("password field element");
    assert!(rt.element_is_secure(&info.path), "field must be authored secure");
    assert!(!rt.has_secure_focus(), "nothing focused yet");
    let (x, y) = rt.find("auth-password").expect("password field");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(2.0 / 60.0);
    assert!(rt.has_secure_focus(), "focused password field must hold secure focus");
}

/// `Enter` on the focused eye toggle flips visibility instead of submitting:
/// the toggle opts into `press_on_return`, pre-empting the `Sign in` default
/// button (WAI-ARIA button pattern, matching the web toggle's `type="button"`).
#[test]
fn enter_on_the_focused_toggle_flips_it_without_submitting() {
    let mut rt = headless_scene_rt("auth-password");
    focus_toggle_via_tab(&mut rt);
    rt.key(KeyEvent::from(Key::Enter));
    rt.frame(3.0 / 60.0);
    rt.frame(4.0 / 60.0);
    assert_eq!(
        rt.state.auth.shown(),
        ente_feature_auth::PasswordShown::Shown,
        "Enter must flip the focused toggle"
    );
    assert!(
        matches!(rt.state.auth.auth(), ente_feature_auth::AuthState::Password { .. }),
        "Enter on the toggle must not submit: {:?}",
        rt.state.auth.auth()
    );
}

/// Clicking the eye toggle must not steal the field's focus: type, click the
/// toggle with the pointer, type again — the value appends, the caret follows,
/// and focus never leaves the field (official `onMouseDown` preventDefault
/// keeps focus in the input, `TextField.tsx:93-97`).
#[test]
fn clicking_the_toggle_keeps_field_focus_for_typing() {
    let mut rt = headless_scene_rt("auth-password");
    type_text(&mut rt, "auth-password", "abc");
    press(&mut rt, "auth-password-toggle");
    // Type without touching the pointer: with focus preserved this appends;
    // with focus stolen the keys reach nothing.
    for c in "def".chars() {
        rt.key(KeyEvent::from(Key::Text(c.to_string())));
    }
    rt.frame(3.0 / 60.0);
    rt.frame(4.0 / 60.0);
    assert_eq!(rt.state.auth.password_edit().text, "abcdef");
    assert_eq!(rt.state.auth.shown(), ente_feature_auth::PasswordShown::Shown);
    let edit = rt.state.auth.password_edit();
    assert_eq!(
        (edit.anchor, edit.focus),
        (6, 6),
        "caret must sit after the appended text"
    );
    let focused = rt.elements().into_iter().filter(|e| !e.exiting).find(|e| e.focused);
    assert_eq!(
        focused.as_ref().and_then(|e| e.key.as_deref()),
        Some("auth-password"),
        "focus must stay in the password field"
    );
}

/// `Tab` reaches the eye toggle and `Space` flips it through the production
/// key path.
#[test]
fn tab_reaches_the_toggle_and_space_flips_it() {
    let mut rt = headless_scene_rt("auth-password");
    focus_toggle_via_tab(&mut rt);
    rt.key(KeyEvent::from(Key::Text(" ".into())));
    rt.frame(3.0 / 60.0);
    rt.frame(4.0 / 60.0);
    assert_eq!(
        rt.state.auth.shown(),
        ente_feature_auth::PasswordShown::Shown,
        "Space must flip the Tab-focused toggle"
    );
}

/// Click the password field, then `Tab` to the eye toggle, asserting the
/// toggle holds focus (ARIA `aria-pressed` target, `TextField.tsx:150`).
fn focus_toggle_via_tab(rt: &mut rune::Runtime<State>) {
    let (x, y) = rt.find("auth-password").expect("password field");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(2.0 / 60.0);
    rt.key(KeyEvent::from(Key::Tab));
    rt.frame(3.0 / 60.0);
    rt.frame(4.0 / 60.0);
    let toggle = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("auth-password-toggle"))
        .expect("toggle element");
    assert!(toggle.focused, "Tab must reach the eye toggle");
}

/// A server error clears on the first keystroke like formik's `setFieldValue`
/// (`VerifyMasterPasswordForm.tsx:50-76`); the machine stays `Failed` so a
/// fix-and-resubmit still chains `Retry`.
#[test]
fn typing_clears_the_password_server_error() {
    let mut rt = headless_scene_rt("auth-password-error");
    assert!(
        texts(&rt).iter().any(|t| t.contains("Incorrect password")),
        "{:?}",
        texts(&rt)
    );
    type_text(&mut rt, "auth-password", "x");
    assert!(
        !texts(&rt).iter().any(|t| t.contains("Incorrect password")),
        "typing must clear the server error: {:?}",
        texts(&rt)
    );
    assert!(
        matches!(rt.state.auth.auth(), ente_feature_auth::AuthState::Failed { .. }),
        "clearing is view-only; the machine stays Failed: {:?}",
        rt.state.auth.auth()
    );
}

/// Same dismissal on the code screen (`VerifyEmailForm.tsx:26-57` clears
/// `errors.code` on the next `setFieldValue`).
#[test]
fn typing_clears_the_code_server_error() {
    let mut rt = headless_scene_rt("auth-code-error");
    assert!(
        texts(&rt).iter().any(|t| t.contains("Invalid verification code")),
        "{:?}",
        texts(&rt)
    );
    type_text(&mut rt, "auth-code-0", "1");
    assert!(
        !texts(&rt).iter().any(|t| t.contains("Invalid verification code")),
        "typing must clear the server error: {:?}",
        texts(&rt)
    );
    assert!(
        matches!(rt.state.auth.auth(), ente_feature_auth::AuthState::Failed { .. }),
        "clearing is view-only; the machine stays Failed: {:?}",
        rt.state.auth.auth()
    );
}

/// Same dismissal on the email screen (`LoginForm.tsx` formik clears the
/// field error on the next change).
#[test]
fn typing_clears_the_email_server_error() {
    let mut rt = headless_scene_rt("auth-email-error");
    assert!(
        texts(&rt).iter().any(|t| t.contains("Email not registered")),
        "{:?}",
        texts(&rt)
    );
    type_text(&mut rt, "auth-email", "x");
    assert!(
        !texts(&rt).iter().any(|t| t.contains("Email not registered")),
        "typing must clear the server error: {:?}",
        texts(&rt)
    );
    assert!(
        matches!(rt.state.auth.auth(), ente_feature_auth::AuthState::Failed { .. }),
        "clearing is view-only; the machine stays Failed: {:?}",
        rt.state.auth.auth()
    );
}

/// A 120-character paste scrolls under the caret with the toggle inside the
/// box: the single-line input keeps one line and scrolls sideways under its
/// caret instead of wrapping or pushing the fixed 20 pt toggle out
/// (`TextField.tsx` `FieldBox` keeps the toggle fixed while the input scrolls).
#[test]
fn long_password_scrolls_under_the_caret_with_the_toggle_inside() {
    let mut rt = headless_scene_rt("auth-password");
    let (x, y) = rt.find("auth-password").expect("password field");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(2.0 / 60.0);
    rt.paste("x".repeat(120));
    rt.frame(3.0 / 60.0);
    rt.frame(4.0 / 60.0);
    assert_eq!(rt.state.auth.password_edit().text.len(), 120);
    let ([bx, by, bw, bh], _) = rt.presented("auth-password-box").expect("field box presented");
    let ([tx, ty, tw, th], _) = rt.presented("auth-password-toggle").expect("toggle presented");
    assert!(
        tx >= bx && tx + tw <= bx + bw && ty >= by && ty + th <= by + bh,
        "toggle must stay inside the field box: box [{bx}, {by}, {bw}, {bh}], toggle [{tx}, {ty}, {tw}, {th}]"
    );
    assert!(
        (bx + bw) - (tx + tw) <= 60.0,
        "toggle must sit near the box's right edge, not pushed out: box right {}, toggle right {}",
        bx + bw,
        tx + tw
    );
    // The focused field publishes its caret line: it must draw inside the
    // input's visible rect, left of the toggle, after pasting at the end.
    let ([ix, iy, iw, ih], _) = rt.presented("auth-password").expect("input presented");
    let caret = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("auth-password"))
        .and_then(|e| e.caret)
        .expect("focused field must publish its caret");
    assert!(
        caret[0] >= ix && caret[0] + caret[2] <= ix + iw && caret[1] >= iy && caret[1] + caret[3] <= iy + ih,
        "caret must draw inside the input: input [{ix}, {iy}, {iw}, {ih}], caret {caret:?}"
    );
    assert!(
        caret[0] + caret[2] <= tx,
        "caret must stay left of the toggle: caret {caret:?}, toggle x {tx}"
    );
    // Without `single_line`, Enter would insert a newline instead of
    // submitting through the primary chain.
    rt.key(KeyEvent::from(Key::Enter));
    rt.frame(5.0 / 60.0);
    rt.frame(6.0 / 60.0);
    assert!(
        matches!(rt.state.auth.auth(), ente_feature_auth::AuthState::Failed { .. }),
        "Enter in the single-line field must submit: {:?}",
        rt.state.auth.auth()
    );
}

/// The eye toggle is inert while busy: no focus, no press, no visibility
/// flip (official `disabled`, `TextField.tsx:269-272`).
#[test]
fn toggle_stays_inert_while_busy() {
    let mut rt = headless_scene_rt("auth-password-busy");
    let (x, y) = rt.find("auth-password-toggle").expect("busy toggle");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(2.0 / 60.0);
    rt.frame(3.0 / 60.0);
    assert_eq!(
        rt.state.auth.shown(),
        ente_feature_auth::PasswordShown::Hidden,
        "pressing the busy toggle must not flip visibility"
    );
}

/// The eye toggle names the password input it shows and hides (official
/// `aria-controls={inputID}`, `TextField.tsx:151`).
#[test]
fn toggle_names_its_input_through_accessibility() {
    let rt = headless_scene_rt("auth-password");
    let tree = format!("{:?}", rt.accessibility_json());
    assert!(
        tree.contains("\"controls\": Array [String(\"auth-password\")]"),
        "toggle must control the password input: {tree:?}"
    );
}

#[test]
fn leaving_the_password_screen_clears_the_typed_secret() {
    // `Back` from `Password` emits `ClearSecrets` (`docs/design/auth.md` §3.1); the shell
    // must execute it, or the typed password would survive on the email screen.
    let mut rt = headless_scene_rt("auth-password");
    rt.state.auth.set_password("sentinel-hunter2");
    let (x, y) = rt.find("auth-change-email").expect("change-email link");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(2.0 / 60.0);
    assert!(matches!(rt.state.auth.auth(), ente_feature_auth::AuthState::Email(_)));
    assert!(
        rt.state.auth.password_edit().text.is_empty(),
        "ClearSecrets must wipe the typed password on Back"
    );
}

#[test]
fn recovery_screen_shows_every_control() {
    // Every official control exists on the live form (`RecoveryForm.tsx:84-172`):
    // title, subtitle, labelled textarea with placeholder, Recover button and
    // both footer links. No placeholder screen (checklist #7).
    let rt = headless_scene_rt("auth-recover");
    assert!(rt.find("auth-recover-screen").is_some());
    assert!(rt.find("auth-placeholder").is_none(), "no developer placeholder");
    assert!(rt.find("auth-primary").is_some(), "Recover button");
    assert!(rt.find("auth-recovery-help").is_some(), "No recovery key? link");
    assert!(rt.find("auth-recovery-back").is_some(), "Go back link");
    assert!(rt.find("auth-recovery").is_some(), "recovery textarea");
    let shown: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    for copy in [
        "Recover account",
        "Enter the recovery key you saved when you created your account.",
        "Recovery key",
        "Recover",
        "No recovery key?",
        "Go back",
    ] {
        assert!(shown.iter().any(|t| t == copy), "missing {copy:?}: {shown:?}");
    }
    // The empty textarea carries the official placeholder instead of a value
    // (visible in the `auth-recover` snapshot; the placeholder is not element
    // text in the accessibility tree, so the render pins it).
    assert!(shown.iter().all(|t| !t.contains("abandon")), "{shown:?}");
}

#[test]
fn recovery_screen_busy_error_and_empty_states_render() {
    // UI parity in every state (checklist #7): busy, error and empty screens
    // keep every control instead of hiding links behind progress.
    for scene in ["auth-recover-busy", "auth-recover-error", "auth-recover-empty"] {
        let rt = headless_scene_rt(scene);
        assert!(rt.find("auth-recover-screen").is_some(), "{scene}");
        assert!(
            rt.find("auth-placeholder").is_none(),
            "{scene}: no developer placeholder"
        );
        assert!(rt.find("auth-primary").is_some(), "{scene}: Recover button stays");
        assert!(rt.find("auth-recovery-help").is_some(), "{scene}: help link stays");
        assert!(rt.find("auth-recovery-back").is_some(), "{scene}: back link stays");
    }
    let rt = headless_scene_rt("auth-recover-error");
    let shown: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(
        shown.iter().any(|t| t == "Incorrect recovery key"),
        "the field error must show under the textarea: {shown:?}"
    );
    // The wrong key stays for correction; a fixture 24-word key wraps the box.
    assert!(shown.iter().any(|t| t.contains("abandon")), "{shown:?}");
}

#[test]
fn recovery_help_dialog_dismisses_to_the_form() {
    // The Sorry dialog (`RecoverAccountForm.tsx:26-61`) renders as a modal page
    // with its copy and a single OK; dismissing restores the recovery form.
    let mut rt = headless_scene_rt("auth-recover-help");
    assert!(rt.find("auth-recovery-help").is_some());
    assert!(rt.find("auth-recover-screen").is_none(), "the dialog replaces the form");
    let shown: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(shown.iter().any(|t| t == "Sorry"), "{shown:?}");
    assert!(shown.iter().any(|t| t.contains("cannot be decrypted")), "{shown:?}");
    let (x, y) = rt.find("auth-recovery-help-ok").expect("OK button");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(2.0 / 60.0);
    rt.frame(3.0 / 60.0);
    assert!(
        matches!(rt.state.auth.auth(), ente_feature_auth::AuthState::Recovery { .. }),
        "OK must dismiss back to the recovery form"
    );
    assert!(rt.find("auth-recover-screen").is_some());
}

#[test]
fn recovery_footer_links_navigate() {
    // Production paths: `Go back` is `router.back()` (`recover.tsx:81`) and
    // `No recovery key?` opens the Sorry dialog (`RecoveryForm.tsx:23-62`).
    let mut rt = headless_scene_rt("auth-recover");
    let (x, y) = rt.find("auth-recovery-back").expect("Go back link");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(2.0 / 60.0);
    assert!(
        matches!(rt.state.auth.auth(), ente_feature_auth::AuthState::Password { .. }),
        "Go back must restore the password form"
    );
    let mut rt = headless_scene_rt("auth-recover");
    let (x, y) = rt.find("auth-recovery-help").expect("No recovery key? link");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(2.0 / 60.0);
    assert!(
        matches!(rt.state.auth.auth(), ente_feature_auth::AuthState::RecoveryHelp { .. }),
        "the help link must open the dialog"
    );
    assert!(rt.find("auth-recovery-help").is_some());
}

#[test]
fn recovery_empty_submit_shows_required() {
    // Pressing Recover with an empty key arms the inline `Required` through the
    // production press path (`RecoveryForm.tsx:80-93` sets the field error).
    let mut rt = headless_scene_rt("auth-recover");
    let (x, y) = rt.find("auth-primary").expect("Recover button");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(2.0 / 60.0);
    rt.frame(3.0 / 60.0);
    assert!(
        matches!(rt.state.auth.auth(), ente_feature_auth::AuthState::Recovery { .. }),
        "empty submit stays on the recovery form"
    );
    let shown: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(shown.iter().any(|t| t == "Required"), "{shown:?}");
}
