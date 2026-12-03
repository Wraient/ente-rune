//! Password screen: entry form over the SRP password state (`docs/design/auth.md` §4).
//!
//! Layout and copy follow `CredentialsForm.tsx:15-91`, `VerifyMasterPasswordForm.tsx:31-93`
//! and `credentials.tsx:368` at ente rev `82415ed`.

#![forbid(unsafe_code)]

use ente_ui::icons;
use ente_ui::tokens::auth::{AuthPalette, space as aspace, type_ as atype};
use rune::{Align, Autofill, El, Tx, col, el, icon, row, text, text_input};

use crate::password::{PasswordShown, PasswordValidity};
use crate::screen::{
    FormMode, PASSWORD_KEY, PRIMARY_KEY, change_email_press, forgot_press, host_line, primary_press, run,
};
use crate::view::{LoginView, ServerError};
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
    // A dismissal hides the stale server copy on the first keystroke
    // (formik clears on the next `setFieldValue`,
    // `VerifyMasterPasswordForm.tsx:50-76`).
    let error = match mode.failed() {
        Some(message) if v.server_error() == ServerError::Fresh => Some(message),
        _ if v.password_hint() == PasswordValidity::Empty => Some("Required"),
        _ => None,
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

/// Password field (`TextField.tsx:114-176` with show/hide toggle): the view-owned
/// secure `TextEdit` in the 52 pt box with a fixed 20 pt eye toggle beside it.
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
    // Rune owns the buffer, caret, selection and reveal masking: `secure`
    // masks before layout, keeps the text out of the accessibility tree, skips
    // the layout/raster caches, wipes its buffers and enables OS secure-keyboard
    // mode, while `revealed(shown)` follows the `PasswordShown` enum. Typing,
    // selection, Ctrl/Cmd+A, word delete, IME and native paste come from the
    // framework (`rune/src/el/input.rs:343-385`, `rune-edit/src/secure.rs:50-86`
    // at the pinned rev). `single_line` scrolls a long password sideways under
    // its caret, so the fixed toggle never leaves the box.
    let mut input = text_input(v.password_edit(), atype::BODY)
        .key(PASSWORD_KEY)
        .label("Password")
        .single_line()
        .secure()
        .revealed(shown)
        .autofill(Autofill::CurrentPassword)
        .caret(ap.text, ap.primary.alpha(0.25))
        // The input takes the free width while the toggle keeps its 20 pt, so
        // a long password scrolls inside the field instead of pushing the
        // toggle out (`TextField.tsx:207-212` flex input plus fixed toggle).
        .grow(1.0)
        .min_w(0.0)
        // The 52 pt box centres its line like an HTML `<input>`
        // (`TextField.tsx:207-212` `alignItems: center`).
        .align_y(Align::Center)
        // reason: deliberate difference, same as the email field — official
        // dims a disabled value to `text_disabled` (`TextField.tsx:244-248`,
        // illegible on the disabled fill, plainly a contrast bug, not copied).
        // The buffer is cleared on submit, so the busy screen shows an empty
        // field either way.
        .color(if busy { ap.text_muted } else { ap.text })
        .focusable(!busy);
    if !busy {
        input = input
            .on_edit(move |s: &mut S| lens_mut(s).password_edit_mut())
            .on_input_change(move |s: &mut S, _tx: &mut Tx| {
                lens_mut(s).password_changed();
            })
            .on_submit(move |s: &mut S, tx: &mut Tx| {
                let events = lens_mut(s).primary_events();
                run(s, lens_mut, events, tx);
            });
    }
    let toggle_icon = if shown { &icons::EYE_OFF } else { &icons::EYE };
    let mut toggle = el()
        .key("auth-password-toggle")
        .role("button")
        .label("Show or hide password")
        // Official `aria-pressed` (`TextField.tsx:150`) and `aria-controls`
        // (`TextField.tsx:151`) naming the input this toggle shows and hides.
        .checked(shown)
        .controls(PASSWORD_KEY)
        .focusable(!busy)
        .disabled(busy)
        .keyboard_focus_only()
        // A click runs `on_press` without taking focus (official `onMouseDown`
        // preventDefault keeps focus in the input, `TextField.tsx:93-97`), and
        // leaves the field focused instead of blurring it.
        .preserve_focus_on_press(true)
        // `Enter` flips the focused toggle instead of submitting through the
        // `Sign in` default button (WAI-ARIA button pattern; the official
        // `type="button"` never submits).
        .press_on_return()
        .focus_ring(1.0, 2.0, ap.primary)
        .size(20.0, 20.0)
        .center()
        // Official dims the toggle icon while disabled (`TextField.tsx:269-272`).
        .child(icon(toggle_icon, 20.0).color(if busy { ap.text_disabled } else { ap.text_faint }));
    if !busy {
        toggle = toggle.on_press(move |s: &mut S| lens_mut(s).toggle_password());
    }
    col()
        .gap(9.0)
        .child(text("Password").font(atype::MINI).color(ap.text_muted))
        .child(
            row()
                .key("auth-password-box")
                .w_full()
                .h(aspace::FIELD_H)
                .px(aspace::FIELD_PAD_X)
                .gap(8.0)
                .items_center()
                .radius(aspace::FIELD_RADIUS)
                .fill(if busy { ap.field_disabled } else { ap.field })
                .border(1.0, stroke)
                .focus_within_ring(1.0, -1.0, ring)
                .child(input)
                .child(toggle),
        )
}
