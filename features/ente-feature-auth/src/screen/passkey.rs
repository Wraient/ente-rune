//! Passkey waiting screen (`PasskeyVerificationForm.tsx:29-132`,
//! `LoginComponents.tsx:74-158` @82415edd). The browser does the WebAuthn
//! ceremony; this screen waits, re-opens it, or checks status. No polling
//! timer: completion arrives via the `ente://app/passkeys/finish` deep link.

use ente_ui::icons;
use ente_ui::tokens::auth::{AuthPalette, space as aspace, type_ as atype};
use rune::{El, Tx, col, icon, row, text};

use crate::machine::{AuthEvent, PasskeyPhase, SecondFactorOptions, TwoFactorKind};
use crate::view::{LoginView, ServerError};
use crate::widgets::{
    error_message, header, primary_button, secondary_button, spinner, subtitle_with_email, text_link,
};

use super::{FormMode, run};

/// `Waiting`/`Checking` show the spinner card with `Check status` primary;
/// `Stalled` (a manual check answered still-pending) swaps to the caution card
/// with `Open the browser window again` primary.
pub(super) fn passkey_screen<S: 'static>(
    v: &LoginView,
    ap: &AuthPalette,
    lens_mut: fn(&mut S) -> &mut LoginView,
    mode: FormMode<'_>,
    prior: &SecondFactorOptions,
    phase: PasskeyPhase,
) -> El {
    let checking = matches!(phase, PasskeyPhase::Checking { .. });
    let stalled = matches!(phase, PasskeyPhase::Stalled);
    let busy = mode.busy() || checking;
    let error = match mode.failed() {
        Some(message) if v.server_error() == ServerError::Fresh => Some(message),
        _ => None,
    };
    let check = |primary: bool| {
        let label = "Check status";
        let press = check_press(lens_mut);
        if primary {
            primary_button(ap, "auth-passkey-check", label, checking, busy && !checking, press)
        } else {
            secondary_button(ap, "auth-passkey-check", label, checking, busy && !checking, press)
        }
    };
    let reopen = |primary: bool| {
        let label = "Open the browser window again";
        let press = reopen_press(lens_mut);
        if primary {
            primary_button(ap, "auth-passkey-reopen", label, false, busy, press)
        } else {
            secondary_button(ap, "auth-passkey-reopen", label, false, busy, press)
        }
    };
    let (first, second) = if stalled {
        (reopen(true), check(false))
    } else {
        (check(true), reopen(false))
    };
    let mut body = col()
        .key("auth-passkey-screen")
        .gap(aspace::FORM_GAP)
        .child(header(
            ap,
            "Verify your passkey",
            subtitle_with_email(ap, "We opened a browser window for ", &prior.email),
        ))
        .child(status_card(ap, stalled))
        .child(
            col().gap(aspace::FOOTER_GAP).child(first).child(second).child(
                row()
                    .gap(16.0)
                    .justify_between()
                    .child(text_link(
                        ap,
                        "auth-passkey-recover",
                        "Recover account",
                        !busy,
                        false,
                        recover_press(lens_mut),
                    ))
                    .child(text_link(
                        ap,
                        "auth-change-email",
                        "Change email",
                        !busy,
                        false,
                        change_email_restart_press(lens_mut),
                    )),
            ),
        );
    if let Some(message) = error {
        body = body.child(error_message(ap, "auth-error", message));
    }
    body
}

/// Status card (`PasskeyVerificationForm.tsx:124-176`): waiting or still-waiting copy.
fn status_card(ap: &AuthPalette, stalled: bool) -> El {
    let (icon_el, title, caption) = if stalled {
        (
            icon(&icons::ALERT_CIRCLE, 20.0).color(ap.caution),
            "Still waiting",
            "The browser window may have been closed before you finished. Open it again to retry.",
        )
    } else {
        (
            spinner(ap.primary),
            "Waiting for verification...",
            "This page updates on its own",
        )
    };
    row()
        .w_full()
        .key("auth-passkey-status")
        .role("status")
        .gap(12.0)
        .items_center()
        .padding(16.0)
        .radius(20.0)
        .fill(if stalled { ap.caution.alpha(0.12) } else { ap.field })
        .border(1.0, if stalled { ap.caution.alpha(0.32) } else { ap.stroke })
        .child(icon_el)
        .child(
            col()
                .grow(1.0)
                .gap(2.0)
                .child(text(title).font(atype::BODY).color(ap.text))
                .child(text(caption).font(atype::MINI).color(ap.text_muted).wrap()),
        )
}

/// On a `Failed` over the waiting form, actions chain `Retry` first (restoring
/// the form), like the primary button's silent chain; elsewhere the action alone.
fn press_events<S: 'static>(s: &mut S, lens_mut: fn(&mut S) -> &mut LoginView, event: AuthEvent) -> Vec<AuthEvent> {
    if matches!(lens_mut(s).auth(), crate::machine::AuthState::Failed { .. }) {
        vec![AuthEvent::Retry, event]
    } else {
        vec![event]
    }
}

fn check_press<S: 'static>(lens_mut: fn(&mut S) -> &mut LoginView) -> impl Fn(&mut S, &mut Tx) + 'static {
    move |s: &mut S, tx: &mut Tx| {
        let events = press_events(s, lens_mut, AuthEvent::CheckPasskeyStatus);
        run(s, lens_mut, events, tx);
    }
}

fn reopen_press<S: 'static>(lens_mut: fn(&mut S) -> &mut LoginView) -> impl Fn(&mut S, &mut Tx) + 'static {
    move |s: &mut S, tx: &mut Tx| {
        let events = press_events(s, lens_mut, AuthEvent::OpenPasskey);
        run(s, lens_mut, events, tx);
    }
}

fn recover_press<S: 'static>(lens_mut: fn(&mut S) -> &mut LoginView) -> impl Fn(&mut S, &mut Tx) + 'static {
    move |s: &mut S, tx: &mut Tx| {
        let events = press_events(s, lens_mut, AuthEvent::RecoverTwoFactor(TwoFactorKind::Passkey));
        run(s, lens_mut, events, tx);
    }
}

/// `Change email` is the official logout to the login page
/// (`PasskeyVerificationForm.tsx:34,120-125`): `Restart`, chained after `Retry`
/// on `Failed`. Escape/`Back` still stops at the factor choice screen.
fn change_email_restart_press<S: 'static>(
    lens_mut: fn(&mut S) -> &mut LoginView,
) -> impl Fn(&mut S, &mut Tx) + 'static {
    move |s: &mut S, tx: &mut Tx| {
        let events = if matches!(lens_mut(s).auth(), crate::machine::AuthState::Failed { .. }) {
            vec![AuthEvent::Retry, AuthEvent::Restart]
        } else {
            vec![AuthEvent::Restart]
        };
        run(s, lens_mut, events, tx);
    }
}
