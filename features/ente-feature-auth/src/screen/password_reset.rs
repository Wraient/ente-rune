//! Post-recovery password reset screen (`docs/design/auth.md` §2.1, §4).
//!
//! Layout and copy follow `web/packages/accounts/pages/change-password.tsx:77-88` and
//! `components/auth/SetPasswordForm.tsx` + `NewPasswordForm.tsx` at ente rev `82415ed`:
//! title + recovery-key warning, two secure fields with reveal toggles, the zxcvbn
//! strength message under the first field, `Change password` disabled while weak, and
//! `Generating encryption keys...` under the button while the Argon2 update runs. The
//! reset presentation has no back link.

#![forbid(unsafe_code)]

use ente_ui::icons;
use ente_ui::tokens::auth::{AuthPalette, space as aspace, type_ as atype};
use rune::{Align, Autofill, El, Tx, col, el, icon, row, text, text_input};

use crate::password::{NewPasswordValidity, PasswordShown, PasswordSlot, PasswordStrength};
use crate::screen::{CONFIRM_PASSWORD_KEY, FormMode, NEW_PASSWORD_KEY, PRIMARY_KEY, primary_press, run};
use crate::view::{LoginView, ServerError};
use crate::widgets::{header, primary_button};

/// The reset card (`change-password.tsx:77-88` with `SetPasswordForm`).
pub(crate) fn change_password_screen<S: 'static>(
    v: &LoginView,
    ap: &AuthPalette,
    lens_mut: fn(&mut S) -> &mut LoginView,
    mode: FormMode<'_>,
) -> El {
    let busy = mode.busy();
    // reason: the official confirm field shows `Required` / `Passwords don't match`
    // (`NewPasswordForm.tsx:62-80`) and a failed submit puts `generic_error` or
    // `password_generation_failed` on the same field (`change-password.tsx:52-65`); the
    // view-owned hint clears on the next confirm edit, the server copy on the next edit.
    let error = match mode.failed() {
        Some(message) if v.server_error() == ServerError::Fresh => Some(message),
        _ => match v.new_password_hint() {
            NewPasswordValidity::Unchecked => None,
            NewPasswordValidity::Required => Some("Required"),
            NewPasswordValidity::Mismatch => Some("Passwords don't match"),
        },
    };
    let strength = v.new_password_strength();
    let strength_visible = !v.reset_password_edit(PasswordSlot::New).text.is_empty();
    let mut password = col().gap(8.0).child(secure_field(
        v,
        ap,
        lens_mut,
        PasswordSlot::New,
        NEW_PASSWORD_KEY,
        "auth-new-password-toggle",
        "Password",
        "Choose a strong password",
        busy,
        false,
    ));
    if strength_visible {
        password = password.child(strength_message(ap, strength));
    }
    let mut fields = col().gap(aspace::FIELDS_GAP).child(password).child(secure_field(
        v,
        ap,
        lens_mut,
        PasswordSlot::Confirm,
        CONFIRM_PASSWORD_KEY,
        "auth-confirm-password-toggle",
        "Confirm password",
        "Type it once more",
        busy,
        error.is_some(),
    ));
    if let Some(message) = error {
        // Official `SetPasswordForm` passes the error as MUI `helperText` under the
        // confirm field (12/16, no message icon); the long `password_generation_failed`
        // copy wraps there.
        fields = fields.child(
            text(message)
                .key("auth-error")
                .role("alert")
                .font(atype::MINI)
                .color(ap.warning)
                .w_full()
                .wrap(),
        );
    }
    let mut footer = col().gap(aspace::FOOTER_GAP).child(primary_button(
        ap,
        PRIMARY_KEY,
        "Change password",
        busy,
        strength.is_weak(),
        primary_press(lens_mut),
    ));
    if busy {
        // Official `SetPasswordForm` shows this under the button while submitting,
        // because the sensitive Argon2 derivation takes a visible moment.
        footer = footer.child(
            row().key("auth-key-generation").role("status").justify_center().child(
                text("Generating encryption keys...")
                    .font(atype::MINI)
                    .color(ap.text_muted),
            ),
        );
    }
    col()
        .key("auth-change-password-screen")
        .gap(aspace::FORM_GAP)
        .child(header(
            ap,
            "Change password",
            text("We don't store your password. If you forget it, the only way back to your account is your recovery key.")
                .font(atype::SUBTITLE)
                .color(ap.text_muted)
                .wrap(),
        ))
        .child(fields)
        .child(footer)
}

/// One secure field with its reveal toggle (`TextField.tsx:114-176`), matching the login
/// password field: 52 pt box, label above, masked buffer with a fixed 20 pt eye.
#[expect(clippy::too_many_arguments)] // reason: one field builder's plain screen props; a struct would obscure the layout
fn secure_field<S: 'static>(
    v: &LoginView,
    ap: &AuthPalette,
    lens_mut: fn(&mut S) -> &mut LoginView,
    slot: PasswordSlot,
    input_key: &'static str,
    toggle_key: &'static str,
    label: &'static str,
    placeholder: &'static str,
    busy: bool,
    error: bool,
) -> El {
    let stroke = if error { ap.warning } else { ap.stroke };
    let ring = if error { ap.warning } else { ap.primary };
    let shown = v.reset_password_shown(slot) == PasswordShown::Shown;
    let mut input = text_input(v.reset_password_edit(slot), atype::BODY)
        .key(input_key)
        .label(label)
        .single_line()
        .secure()
        .revealed(shown)
        .autofill(Autofill::NewPassword)
        .placeholder(placeholder, ap.text_faint)
        .caret(ap.text, ap.primary.alpha(0.25))
        .grow(1.0)
        .min_w(0.0)
        .align_y(Align::Center)
        .color(if busy { ap.text_muted } else { ap.text })
        .focusable(!busy);
    if !busy {
        input = input
            .on_edit(move |s: &mut S| lens_mut(s).reset_password_edit_mut(slot))
            .on_input_change(move |s: &mut S, _tx: &mut Tx| {
                lens_mut(s).reset_password_changed(slot);
            })
            .on_submit(move |s: &mut S, tx: &mut Tx| {
                let events = lens_mut(s).primary_events();
                run(s, lens_mut, events, tx);
            });
    }
    let toggle_icon = if shown { &icons::EYE_OFF } else { &icons::EYE };
    let mut toggle = el()
        .key(toggle_key)
        .role("button")
        .label("Show or hide password")
        .checked(shown)
        .controls(input_key)
        .focusable(!busy)
        .disabled(busy)
        .keyboard_focus_only()
        .preserve_focus_on_press(true)
        .press_on_return()
        .focus_ring(1.0, 2.0, ap.primary)
        .size(20.0, 20.0)
        .center()
        .child(icon(toggle_icon, 20.0).color(if busy { ap.text_disabled } else { ap.text_faint }));
    if !busy {
        toggle = toggle.on_press(move |s: &mut S| lens_mut(s).toggle_reset_password(slot));
    }
    col()
        .gap(9.0)
        .child(text(label).font(atype::MINI).color(ap.text_muted))
        .child(
            row()
                .key(format!("{input_key}-box"))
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

/// `PasswordStrengthMessage` (`components/auth/PasswordStrengthMessage.tsx:18-31`):
/// error/warning/success copy with the message icon, hidden while the field is empty.
fn strength_message(ap: &AuthPalette, strength: PasswordStrength) -> El {
    let (glyph, color) = match strength {
        PasswordStrength::Weak => (&icons::ALERT_CIRCLE, ap.warning),
        PasswordStrength::Moderate => (&icons::ALERT_CIRCLE, ap.caution),
        PasswordStrength::Strong => (&icons::CHECK, ap.primary),
    };
    row()
        .key("auth-password-strength")
        .role(if strength.is_weak() { "alert" } else { "status" })
        .gap(4.0)
        .items_center()
        .child(icon(glyph, 14.0).color(color))
        .child(text(strength.message()).font(atype::MINI).color(color).wrap())
}
