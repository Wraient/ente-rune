//! Passkey waiting screen (`PasskeyVerificationForm.tsx:29-132` @82415edd).

use ente_ui::icons;
use ente_ui::tokens::auth::{AuthPalette, space as aspace, type_ as atype};
use rune::{El, Tx, col, icon, row, text};

use crate::machine::{AuthEvent, PasskeyPhase, SecondFactorOptions, TwoFactorKind};
use crate::view::{LoginView, ServerError};
use crate::widgets::{
    error_message, header, primary_button, secondary_button, spinner, subtitle_with_email, text_link,
};

use super::{FormMode, run};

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
    let error = mode.failed().filter(|_| v.server_error() == ServerError::Fresh);
    let button = |primary: bool, key, label: &str, loading: bool, disabled: bool, press| {
        if primary {
            primary_button(ap, key, label, loading, disabled, press)
        } else {
            secondary_button(ap, key, label, loading, disabled, press)
        }
    };
    let check = |primary: bool| {
        button(
            primary,
            "auth-passkey-check",
            "Check status",
            checking,
            busy && !checking,
            event_press(lens_mut, || AuthEvent::CheckPasskeyStatus),
        )
    };
    let reopen = |primary: bool| {
        button(
            primary,
            "auth-passkey-reopen",
            "Open the browser window again",
            false,
            busy,
            event_press(lens_mut, || AuthEvent::OpenPasskey),
        )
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
        .child(status_card(ap, stalled, v.deep_link_registered()))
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
                        event_press(lens_mut, || AuthEvent::RecoverTwoFactor(TwoFactorKind::Passkey)),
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

fn status_card(ap: &AuthPalette, stalled: bool, registered: bool) -> El {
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
            // Official unwired copy (`LoginComponents.tsx:139-142`): only claim
            // automatic completion once the OS actually routes links to us.
            if registered {
                "This page updates on its own"
            } else {
                "Click Check status after verifying in your browser"
            },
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

pub(super) fn press_events<S: 'static>(
    s: &mut S,
    lens_mut: fn(&mut S) -> &mut LoginView,
    event: AuthEvent,
) -> Vec<AuthEvent> {
    if matches!(lens_mut(s).auth(), crate::machine::AuthState::Failed { .. }) {
        vec![AuthEvent::Retry, event]
    } else {
        vec![event]
    }
}

fn event_press<S: 'static>(
    lens_mut: fn(&mut S) -> &mut LoginView,
    make: fn() -> AuthEvent,
) -> impl Fn(&mut S, &mut Tx) + 'static {
    move |s: &mut S, tx: &mut Tx| {
        let events = press_events(s, lens_mut, make());
        run(s, lens_mut, events, tx);
    }
}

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
