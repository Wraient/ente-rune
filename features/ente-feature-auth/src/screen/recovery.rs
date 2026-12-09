//! Account-recovery screen: recovery-key entry over the recovery state, plus the
//! "No recovery key?" help dialog (`docs/design/auth.md` §4).
//!
//! Layout and copy follow `RecoverAccountForm` and `RecoveryForm`
//! (`web/packages/accounts/components/auth/RecoveryForm.tsx:23-62,84-172`),
//! `web/packages/accounts/pages/recover.tsx:25-85` and
//! `web/packages/base/components/auth/AuthDialog.tsx:67-80` at ente rev `82415ed`.

#![forbid(unsafe_code)]

use ente_ui::tokens::auth::{AuthPalette, space as aspace, type_ as atype};
use rune::{Align, El, ScrollSpec, Tx, col, row, text, text_input};

use crate::machine::{AuthEvent, AuthState, RecoveryKind};
use crate::screen::{FormMode, PRIMARY_KEY, RECOVERY_KEY, esc_to_back, primary_press, run};
use crate::view::{LoginView, RecoveryValidity, ServerError};
use crate::widgets::{error_message, header, primary_button, text_link};

/// Recovery-key entry (`RecoveryForm.tsx:84-172`): title, subtitle, 5-row
/// textarea, `Recover` button and the `No recovery key?` / `Go back` footer
/// (`recover.tsx:81`, `RecoveryForm.tsx:139-171`).
pub(crate) fn recovery_screen<S: 'static>(
    v: &LoginView,
    ap: &AuthPalette,
    lens_mut: fn(&mut S) -> &mut LoginView,
    mode: FormMode<'_>,
    kind: RecoveryKind,
) -> El {
    let busy = mode.busy();
    // Account and second-factor recovery share `RecoveryForm` and differ only in
    // title and subtitle (`RecoveryForm.tsx:66-71`, `two-factor/recover.tsx:108-114`,
    // en-US `translation.json` at 82415edd).
    let (title, subtitle) = match kind {
        RecoveryKind::Account => (
            "Recover account",
            "Enter the recovery key you saved when you created your account.",
        ),
        RecoveryKind::TwoFactor(_) => (
            "Recover two-factor",
            "Enter your recovery key to regain access to your account.",
        ),
    };
    // reason: the machine's `Failed` message dismisses on the first keystroke
    // (formik clears the field error on the next `setFieldValue`,
    // `RecoveryForm.tsx:80-93`); the empty submit arms the view-owned
    // `Required` instead.
    let error = match mode.failed() {
        Some(message) if v.server_error() == ServerError::Fresh => Some(message),
        _ if v.recovery_hint() == RecoveryValidity::Empty => Some("Required"),
        _ => None,
    };
    let mut fields = col()
        .gap(aspace::FIELDS_GAP)
        .child(recovery_field(v, ap, lens_mut, error.is_some(), busy));
    if let Some(message) = error {
        fields = fields.child(error_message(ap, "auth-error", message));
    }
    // reason: the footer links render in every mode (`RecoveryForm.tsx:149-169`
    // renders them unconditionally); only their enablement changes. While busy
    // the machine runs one flight at a time, so clicks there would need
    // queueing — disabled like the password screen. The help link additionally
    // needs a form to restore, so it follows the view's chained events.
    let help_enabled = !v.help_events().is_empty();
    col()
        .key("auth-recover-screen")
        .gap(aspace::FORM_GAP)
        .child(header(
            ap,
            title,
            text(subtitle).font(atype::SUBTITLE).color(ap.text_muted).wrap(),
        ))
        .child(fields)
        .child(
            col()
                .gap(aspace::FOOTER_GAP)
                .child(primary_button(
                    ap,
                    PRIMARY_KEY,
                    "Recover",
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
                            "auth-recovery-help",
                            "No recovery key?",
                            help_enabled,
                            false,
                            help_press(lens_mut),
                        ))
                        .child(text_link(
                            ap,
                            "auth-recovery-back",
                            "Go back",
                            !busy,
                            false,
                            back_press(lens_mut),
                        )),
                ),
        )
}

/// Recovery-key field (`TextField.tsx:114-176,205-230`, multiline): the
/// official 5-row textarea (`RecoveryForm.tsx:104-122`, `minHeight: 112px`),
/// label above and placeholder inside. The view owns a plain buffer (the
/// pasted key stays visible for verification, exactly like the official
/// textarea). Plain `Return` submits while `Shift+Return` breaks the line,
/// matching `handleRecoveryKeyDown` (`RecoveryForm.tsx:125-137`).
fn recovery_field<S: 'static>(
    v: &LoginView,
    ap: &AuthPalette,
    lens_mut: fn(&mut S) -> &mut LoginView,
    error: bool,
    busy: bool,
) -> El {
    let stroke = if error { ap.warning } else { ap.stroke };
    let ring = if error { ap.warning } else { ap.primary };
    let mut input = text_input(v.recovery_edit(), atype::BODY)
        .key(RECOVERY_KEY)
        .label("Recovery key")
        .placeholder("Paste your 24-word recovery key", ap.text_faint)
        .caret(ap.text, ap.primary.alpha(0.25))
        .w_full()
        // reason: the input is content-sized inside the fixed-height viewport
        // below, so the scroll range covers every laid-out line and
        // caret-following can reveal a key longer than the box. The floor keeps
        // the empty box clickable (the official 112 px less the 12 px of box
        // padding); without it an empty field would collapse to one line.
        .min_h(100.0)
        .color(if busy { ap.text_muted } else { ap.text })
        .align_y(Align::Start)
        .focusable(!busy);
    if !busy {
        input = input
            .on_edit(move |s: &mut S| lens_mut(s).recovery_edit_mut())
            .on_input_change(move |s: &mut S, _tx: &mut Tx| {
                lens_mut(s).recovery_changed();
            })
            .on_submit(move |s: &mut S, tx: &mut Tx| {
                let events = lens_mut(s).primary_events();
                run(s, lens_mut, events, tx);
            });
    }
    // reason: the official textarea is exactly 5 rows (`RecoveryForm.tsx:116`,
    // `rows={5}`) with `minHeight: 112px` (`RecoveryForm.tsx:112-113`): the
    // fixed-height box draws the field chrome while the borderless input
    // fills it, so a longer key scrolls inside instead of pushing the form
    // down. Sizing from the text style (`auto_grow`) reports nothing for an
    // empty field, so the fixed official height stands in directly.
    let field = col()
        .key("auth-recovery-box")
        .w_full()
        .h(112.0)
        .px(aspace::FIELD_PAD_X)
        .py(6.0)
        .radius(aspace::FIELD_RADIUS)
        .fill(if busy { ap.field_disabled } else { ap.field })
        .border(1.0, stroke)
        .focus_within_ring(1.0, -1.0, ring)
        .scroll(ScrollSpec { stick_bottom: false })
        .child(input.animate_edit_layout());
    col()
        .gap(9.0)
        .child(text("Recovery key").font(atype::MINI).color(ap.text_muted))
        .child(field)
}

/// The `No recovery key?` link: the account `Sorry` dialog
/// (`RecoveryForm.tsx:23-62`). On a retryable failure the view chains `Retry`
/// first, restoring the form before opening help.
fn help_press<S: 'static>(lens_mut: fn(&mut S) -> &mut LoginView) -> impl Fn(&mut S, &mut Tx) + 'static {
    move |s: &mut S, tx: &mut Tx| {
        let events = lens_mut(s).help_events();
        run(s, lens_mut, events, tx);
    }
}

/// The `Go back` link: `router.back()` (`recover.tsx:81`).
fn back_press<S: 'static>(lens_mut: fn(&mut S) -> &mut LoginView) -> impl Fn(&mut S, &mut Tx) + 'static {
    move |s: &mut S, tx: &mut Tx| run(s, lens_mut, vec![AuthEvent::Back], tx)
}

/// The `Sorry` dialog over account recovery (`RecoverAccountForm.tsx:26-61`,
/// `AuthDialog.tsx:67-80`): title, the end-to-end-encryption copy and a
/// full-width `OK` that dismisses back to the recovery form. Rendered as a
/// modal page like the sign-out dialogs.
pub(crate) fn recovery_help_screen<S: 'static>(
    v: &LoginView,
    ap: &AuthPalette,
    lens_mut: fn(&mut S) -> &mut LoginView,
) -> El {
    let Some(kind) = (match v.auth() {
        AuthState::RecoveryHelp { kind, .. } => Some(*kind),
        _ => None,
    }) else {
        return super::placeholder(ap, v.auth());
    };
    // `RecoveryForm.tsx:23-62` ("Sorry", the end-to-end copy) and
    // `two-factor/recover.tsx:62-76` ("Contact support", the support address):
    // one `OK` dismisses either back to the form.
    let (title, message) = match kind {
        RecoveryKind::Account => (
            "Sorry",
            "Due to the nature of our end-to-end encryption protocol, your data cannot be decrypted without your password or recovery key",
        ),
        RecoveryKind::TwoFactor(_) => (
            "Contact support",
            "Please drop an email to support@ente.com from your registered email address",
        ),
    };
    col()
        .key("auth-recovery-help-page")
        .w_full()
        .h_full()
        .fill(ap.root)
        .center()
        .padding(40.0)
        .child(
            col()
                .key("auth-recovery-help")
                .w_full()
                .max_w(440.0)
                .gap(24.0)
                .padding(32.0)
                .radius(24.0)
                .fill(ap.card)
                .modal_trap()
                // The modal scope stops key previews above this card, so Escape is heard
                // here: dismissing returns to the recovery form.
                .on_key_preview(esc_to_back(lens_mut))
                .child(
                    col()
                        .gap(8.0)
                        .child(text(title).font(atype::TITLE).color(ap.text))
                        .child(text(message).font(atype::SUBTITLE).color(ap.text_muted).wrap()),
                )
                .child(
                    primary_button(
                        ap,
                        "auth-recovery-help-ok",
                        "OK",
                        false,
                        false,
                        move |s: &mut S, tx: &mut Tx| run(s, lens_mut, vec![AuthEvent::DismissHelp], tx),
                    )
                    .on_mount(|_s: &mut S, tx: &mut Tx| tx.focus("auth-recovery-help-ok", true)),
                ),
        )
}
