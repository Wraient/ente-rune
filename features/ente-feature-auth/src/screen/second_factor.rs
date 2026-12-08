//! TOTP second-factor screen (`web/packages/accounts/pages/two-factor/verify.tsx:66-78`,
//! `TwoFactorForm.tsx:19-109`), with the passkey entry for accounts that have one
//! (`SecondFactorChoiceDialog.tsx:14-53`: `Login with TOTP` / `Login with passkey`).

use ente_ui::tokens::auth::{AuthPalette, space as aspace, type_ as atype};
use rune::{El, Tx, col, row, text};

use crate::machine::{AuthEvent, AuthState, FormSnapshot};
use crate::view::{CodeValidity, LoginView, ServerError};
use crate::widgets::{error_message, header, primary_button, secondary_button, text_link};

use super::{FormMode, PRIMARY_KEY, change_email_press, code_boxes, primary_press, run};

/// The options this screen renders, from the live state or the busy/failed snapshot.
fn options(v: &LoginView) -> Option<crate::machine::SecondFactorOptions> {
    match v.auth() {
        AuthState::SecondFactor(opts) => Some(opts.clone()),
        AuthState::Busy { return_to, .. } | AuthState::Failed { return_to, .. } => match return_to.as_ref() {
            FormSnapshot::SecondFactor(opts) => Some(opts.clone()),
            _ => None,
        },
        _ => None,
    }
}

/// Six boxes auto-submit, `Verify` disables below six digits, and a wrong code stays in
/// the zeroizing buffer for correction (#65).
pub(super) fn second_factor_screen<S: 'static>(
    v: &LoginView,
    ap: &AuthPalette,
    lens_mut: fn(&mut S) -> &mut LoginView,
    mode: FormMode<'_>,
) -> El {
    let busy = mode.busy();
    let opts = options(v);
    let accepts_code = opts.as_ref().is_none_or(|o| o.factors.accepts_code());
    let has_passkey = opts.as_ref().is_some_and(|o| o.factors.passkey_target().is_some());
    // reason: the error persists until the next edit, like formik's `setFieldValue`;
    // an incomplete `Enter` arms the inline `Required` (`TwoFactorForm.tsx:28-32`).
    let error = match mode.failed() {
        Some(message) if v.server_error() == ServerError::Fresh => Some(message),
        _ if v.code_hint() == CodeValidity::Incomplete => Some("Required"),
        _ => None,
    };
    let subtitle = if accepts_code {
        "Enter the 6-digit code from your authenticator app."
    } else {
        // `auth_second_factor_choice_subtitle` (en-US `translation.json` @82415edd).
        "Confirm it’s you with the second factor you set up."
    };
    let mut body = col().key("auth-two-factor-screen").gap(aspace::FORM_GAP).child(header(
        ap,
        "Two-factor",
        text(subtitle).font(atype::SUBTITLE).color(ap.text_muted),
    ));
    if accepts_code {
        let mut fields = col()
            .gap(aspace::FIELDS_GAP)
            .child(code_boxes(v, ap, lens_mut, None, error.is_some(), busy));
        if let Some(message) = error {
            fields = fields.child(error_message(ap, "auth-error", message));
        }
        body = body.child(fields);
    } else if let Some(message) = error {
        body = body.child(error_message(ap, "auth-error", message));
    }
    let mut footer = col().gap(aspace::FOOTER_GAP);
    if accepts_code {
        footer = footer.child(primary_button(
            ap,
            PRIMARY_KEY,
            "Verify",
            busy,
            !v.is_six_digits(),
            primary_press(lens_mut),
        ));
    }
    if has_passkey {
        // Official `Both` uses a choice dialog (`second-factor-choice.ts:45-59`);
        // here the choice is a button on this screen (ledger-recorded). Passkey-only
        // has no TOTP form, so its button is primary (`passkey_login`).
        let press = open_passkey_press(lens_mut);
        footer = if accepts_code {
            footer.child(secondary_button(
                ap,
                "auth-passkey-login",
                "Login with passkey",
                false,
                busy,
                press,
            ))
        } else {
            footer.child(primary_button(
                ap,
                PRIMARY_KEY,
                "Login with passkey",
                busy,
                false,
                press,
            ))
        };
    }
    footer = footer.child(
        row()
            .gap(16.0)
            .justify_between()
            // reason: 2FA recovery lands in a later slice; the link is inert in the
            // official position until that screen exists (`TwoFactorForm.tsx:93-99`).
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
    );
    body.child(footer)
}

fn open_passkey_press<S: 'static>(lens_mut: fn(&mut S) -> &mut LoginView) -> impl Fn(&mut S, &mut Tx) + 'static {
    move |s: &mut S, tx: &mut Tx| {
        // On a `Failed` over this screen, restore the form first (the primary
        // button's silent `Retry` chain) or `OpenPasskey` would be ignored.
        let events = if matches!(lens_mut(s).auth(), AuthState::Failed { .. }) {
            vec![AuthEvent::Retry, AuthEvent::OpenPasskey]
        } else {
            vec![AuthEvent::OpenPasskey]
        };
        run(s, lens_mut, events, tx);
    }
}
