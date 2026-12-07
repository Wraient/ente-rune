//! TOTP second-factor screen (`web/packages/accounts/pages/two-factor/verify.tsx:66-78`,
//! `TwoFactorForm.tsx:19-109`).

use ente_ui::tokens::auth::{AuthPalette, space as aspace, type_ as atype};
use rune::{El, Tx, col, row, text};

use crate::view::{CodeValidity, LoginView, ServerError};
use crate::widgets::{error_message, header, primary_button, text_link};

use super::{FormMode, PRIMARY_KEY, change_email_press, code_boxes, primary_press};

/// Six boxes auto-submit, `Verify` disables below six digits, and a wrong code stays in
/// the zeroizing buffer for correction (#65).
pub(super) fn second_factor_screen<S: 'static>(
    v: &LoginView,
    ap: &AuthPalette,
    lens_mut: fn(&mut S) -> &mut LoginView,
    mode: FormMode<'_>,
) -> El {
    let busy = mode.busy();
    // reason: the error persists until the next edit, like formik's `setFieldValue`;
    // an incomplete `Enter` arms the inline `Required` (`TwoFactorForm.tsx:28-32`).
    let error = match mode.failed() {
        Some(message) if v.server_error() == ServerError::Fresh => Some(message),
        _ if v.code_hint() == CodeValidity::Incomplete => Some("Required"),
        _ => None,
    };
    let mut fields = col()
        .gap(aspace::FIELDS_GAP)
        .child(code_boxes(v, ap, lens_mut, None, error.is_some(), busy));
    if let Some(message) = error {
        fields = fields.child(error_message(ap, "auth-error", message));
    }
    col()
        .key("auth-two-factor-screen")
        .gap(aspace::FORM_GAP)
        .child(header(
            ap,
            "Two-factor",
            text("Enter the 6-digit code from your authenticator app.")
                .font(atype::SUBTITLE)
                .color(ap.text_muted),
        ))
        .child(fields)
        .child(
            col()
                .gap(aspace::FOOTER_GAP)
                .child(primary_button(
                    ap,
                    PRIMARY_KEY,
                    "Verify",
                    busy,
                    !v.is_six_digits(),
                    primary_press(lens_mut),
                ))
                .child(
                    row()
                        .gap(16.0)
                        .justify_between()
                        // reason: recovery is #99; the link is inert in the official
                        // position until that screen exists (`TwoFactorForm.tsx:93-99`).
                        .child(text_link(
                            ap,
                            "auth-lost-device",
                            "Lost two-factor device",
                            false,
                            false,
                            |_: &mut S, _: &mut Tx| {},
                        ))
                        .child(text_link(
                            ap,
                            "auth-change-email",
                            "Change email",
                            !busy,
                            false,
                            change_email_press(lens_mut),
                        )),
                ),
        )
}
