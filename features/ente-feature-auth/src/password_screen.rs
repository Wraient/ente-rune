//! Password screen: entry form over the SRP password state (`docs/design/auth.md` §4).
//!
//! Layout and copy follow `CredentialsForm.tsx:15-91`, `VerifyMasterPasswordForm.tsx:31-93`
//! and `credentials.tsx:368` at ente rev `82415ed`.

#![forbid(unsafe_code)]

use ente_ui::icons;
use ente_ui::tokens::auth::{AuthPalette, space as aspace, type_ as atype};
use rune::{El, Key, KeyEvent, Tx, col, el, icon, row, text};

use crate::password::{PasswordEntry, PasswordEntryEvent, PasswordShown, PasswordValidity};
use crate::screen::{
    FormMode, PASSWORD_KEY, PRIMARY_KEY, change_email_press, forgot_press, host_line, primary_press, run,
};
use crate::view::LoginView;
use crate::widgets::{error_message, header, primary_button, subtitle_with_email, text_link};

/// Password entry (`CredentialsForm.tsx:15-91`, `VerifyMasterPasswordForm.tsx:31-93`).
pub(crate) fn password_screen<S: 'static>(
    v: &LoginView,
    ap: &AuthPalette,
    lens_mut: fn(&mut S) -> &mut LoginView,
    email: &str,
    mode: FormMode<'_>,
) -> El {
    let busy = mode.busy();
    // reason: the button keeps the official `Sign in` label on error
    // (`credentials.tsx:368`); `Failed` chains `Retry` silently inside
    // [`LoginView::primary_events`], with the error under the field.
    let error = match mode.failed() {
        Some(message) => Some(message),
        None if v.password_hint() == PasswordValidity::Empty => Some("Required"),
        None => None,
    };
    let mut fields = col()
        .gap(aspace::FIELDS_GAP)
        .child(password_field(v, ap, lens_mut, error.is_some(), busy));
    if let Some(message) = error {
        fields = fields.child(error_message(ap, "auth-error", message));
    }
    // reason: the footer links render in every mode (`CredentialsForm.tsx:36-43`);
    // only their enablement changes. While busy the machine runs one flight at a
    // time, so clicks there would need queueing — disabled like the code screen.
    let forgot_enabled = !v.recover_events().is_empty();
    col()
        .key("auth-password-screen")
        .gap(aspace::FORM_GAP)
        .child(header(
            ap,
            "Enter your password",
            subtitle_with_email(ap, "Signing in as ", email),
        ))
        .child(fields)
        .child(
            col()
                .gap(aspace::FOOTER_GAP)
                .child(primary_button(
                    ap,
                    PRIMARY_KEY,
                    "Sign in",
                    busy,
                    false,
                    primary_press(lens_mut),
                ))
                .child(
                    row()
                        .gap(16.0)
                        .justify_between()
                        .child(text_link(
                            ap,
                            "auth-recover",
                            "Forgot password",
                            forgot_enabled,
                            false,
                            forgot_press(lens_mut),
                        ))
                        .child(text_link(
                            ap,
                            "auth-change-email",
                            "Change email",
                            !busy,
                            false,
                            change_email_press(lens_mut),
                        )),
                )
                .child(host_line(ap)),
        )
}

/// Password field (`TextField.tsx:114-176` with show/hide toggle): a custom secure
/// field over the `Secret` buffer, with caret and eye toggle.
fn password_field<S: 'static>(
    v: &LoginView,
    ap: &AuthPalette,
    lens_mut: fn(&mut S) -> &mut LoginView,
    error: bool,
    busy: bool,
) -> El {
    let stroke = if error { ap.warning } else { ap.stroke };
    let ring = if error { ap.warning } else { ap.primary };
    let shown = v.shown() == PasswordShown::Shown;
    let secret = v.password().expose();
    let caret = v.password_caret().min(secret.len());
    // `display` and its two halves are plain `String`s for Rune's `text` element:
    // the only unzeroized copies beyond the `Secret` (see `LoginView::insert_password`
    // for the zeroized write path). Masked bullets share the char count, so the
    // caret byte index maps through `caret_chars`.
    let display: String = if shown {
        secret.into()
    } else {
        "•".repeat(secret.chars().count())
    };
    let caret_chars = secret[..caret].chars().count();
    let caret_at = if shown {
        caret
    } else {
        display
            .char_indices()
            .nth(caret_chars)
            .map_or(display.len(), |(at, _)| at)
    };
    let mut content = row().gap(0.0).items_center().grow(1.0).min_w(0.0);
    let ink = if busy { ap.text_disabled } else { ap.text };
    content = content.child(text(display[..caret_at].to_string()).font(atype::BODY).color(ink));
    if v.entry() == PasswordEntry::Editing && !busy {
        content = content.child(el().w(2.0).h(20.0).fill(ap.text));
    }
    content = content.child(text(display[caret_at..].to_string()).font(atype::BODY).color(ink));
    let toggle_icon = if shown { &icons::EYE_OFF } else { &icons::EYE };
    let mut toggle = el()
        .key("auth-password-toggle")
        .role("button")
        .label("Show or hide password")
        .focusable(!busy)
        .keyboard_focus_only()
        .focus_ring(1.0, 2.0, ap.primary)
        .size(20.0, 20.0)
        .center()
        .child(icon(toggle_icon, 20.0).color(ap.text_faint));
    if !busy {
        toggle = toggle.on_press(move |s: &mut S| lens_mut(s).toggle_password());
    }
    let mut field = row()
        .key(PASSWORD_KEY)
        .role("textbox")
        .label("Password")
        .focusable(!busy)
        .w_full()
        .h(aspace::FIELD_H)
        .px(aspace::FIELD_PAD_X)
        .gap(8.0)
        .items_center()
        .radius(aspace::FIELD_RADIUS)
        .fill(if busy { ap.field_disabled } else { ap.field })
        .border(1.0, stroke)
        .focus_within_ring(1.0, -1.0, ring)
        .child(content)
        .child(toggle);
    if !busy {
        field = field
            .on_key(move |s: &mut S, key: &KeyEvent, tx: &mut Tx| {
                let consumed = !matches!(key.key, Key::Tab) && lens_mut(s).entry() == PasswordEntry::Editing;
                if consumed {
                    let events = lens_mut(s).password_key(key);
                    if !events.is_empty() {
                        run(s, lens_mut, events, tx);
                    }
                }
                consumed
            })
            .on_focus_change(move |s: &mut S, focused: bool, _tx: &mut Tx| {
                lens_mut(s).password_focus_event(if focused {
                    PasswordEntryEvent::Focused
                } else {
                    PasswordEntryEvent::Blurred
                });
            });
    }
    col()
        .gap(9.0)
        .child(text("Password").font(atype::MINI).color(ap.text_muted))
        .child(field)
}
