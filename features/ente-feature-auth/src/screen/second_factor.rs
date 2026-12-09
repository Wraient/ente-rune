//! TOTP second-factor screen (`verify.tsx:66-78`) with the passkey entry.

use ente_ui::tokens::auth::{AuthPalette, space as aspace, type_ as atype};
use rune::{El, Tx, col, row, text};

use crate::machine::{AuthEvent, AuthState, FormSnapshot, TwoFactorKind};
use crate::view::{CodeValidity, LoginView, ServerError};
use crate::widgets::{error_message, header, primary_button, secondary_button, text_link};

use super::{FormMode, PRIMARY_KEY, change_email_press, code_boxes, primary_press, run};

/// Six boxes auto-submit; a wrong code stays buffered for correction (#65).
pub(super) fn second_factor_screen<S: 'static>(
    v: &LoginView,
    ap: &AuthPalette,
    lens_mut: fn(&mut S) -> &mut LoginView,
    mode: FormMode<'_>,
) -> El {
    let busy = mode.busy();
    let opts = match v.auth() {
        AuthState::SecondFactor(opts) => Some(opts),
        AuthState::Busy { return_to, .. } | AuthState::Failed { return_to, .. } => match return_to.as_ref() {
            FormSnapshot::SecondFactor(opts) => Some(opts),
            _ => None,
        },
        AuthState::Booting
        | AuthState::Email(_)
        | AuthState::EmailCode { .. }
        | AuthState::Password { .. }
        | AuthState::PasskeyWaiting { .. }
        | AuthState::Recovery { .. }
        | AuthState::RecoveryHelp { .. }
        | AuthState::ChangePassword { .. }
        | AuthState::SignedIn(_)
        | AuthState::SigningOutConfirm(_)
        | AuthState::SigningOutInProgress(_)
        | AuthState::SignOutNotAdmitted(_)
        | AuthState::SignOutFailed
        | AuthState::BootFailed { .. } => None,
    };
    let accepts_code = opts.is_none_or(|o| o.factors.accepts_code());
    let has_passkey = opts.is_some_and(|o| o.factors.passkey_target().is_some());
    // Official recovery link per factor: the TOTP page routes to `/two-factor/recover`
    // (`TwoFactorForm.tsx:93-99`), the passkey page to the passkey recovery page
    // (`PasskeyVerificationForm.tsx:120-125`). A passkey-only `SecondFactor` is the
    // `Go back` destination from the waiting screen, so it needs its own link.
    let recovery = match opts {
        Some(o) if o.factors.accepts_code() => Some(("Lost two-factor device", TwoFactorKind::Totp)),
        Some(o) if o.factors.passkey_target().is_some() => Some(("Recover account", TwoFactorKind::Passkey)),
        Some(_) | None => None,
    };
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
        // Official `Both` uses a choice dialog; here a button (ledger-recorded).
        // Passkey-only has no TOTP form: its button is primary.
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
            .child(match recovery {
                Some((label, kind)) => text_link(
                    ap,
                    "auth-lost-device",
                    label,
                    !busy,
                    false,
                    recovery_press(lens_mut, kind),
                ),
                // reason: every second-factor state carries its factors; this only
                // covers a defensive `None`, keeping the footer row's geometry.
                None => text_link(
                    ap,
                    "auth-lost-device",
                    "Lost two-factor device",
                    false,
                    false,
                    |_: &mut S, _: &mut Tx| {},
                ),
            })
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

/// A factor's recovery link: `RecoverTwoFactor(kind)`, chained after `Retry`
/// when it sits under a failed form so one click opens recovery.
fn recovery_press<S: 'static>(
    lens_mut: fn(&mut S) -> &mut LoginView,
    kind: TwoFactorKind,
) -> impl Fn(&mut S, &mut Tx) + 'static {
    move |s: &mut S, tx: &mut Tx| {
        let events = super::passkey::press_events(s, lens_mut, AuthEvent::RecoverTwoFactor(kind));
        run(s, lens_mut, events, tx);
    }
}

fn open_passkey_press<S: 'static>(lens_mut: fn(&mut S) -> &mut LoginView) -> impl Fn(&mut S, &mut Tx) + 'static {
    move |s: &mut S, tx: &mut Tx| {
        let events = super::passkey::press_events(s, lens_mut, AuthEvent::OpenPasskey);
        run(s, lens_mut, events, tx);
    }
}
