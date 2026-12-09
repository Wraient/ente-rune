//! Sign-out confirmation, progress, refusal and failure dialogs (`docs/design/auth.md` §3.5, §4).
//! Official: `web/apps/photos/src/components/sidebar/Sidebar.tsx:193-206,858-868` and
//! `web/packages/base/components/MiniDialog.tsx:184-210` at rev `82415edd`.

use ente_ui::icons;
use ente_ui::tokens::auth::{AuthPalette, type_ as atype};
use rune::{Color, El, Tx, col, el, icon, row, text};

use crate::machine::{AuthEvent, AuthState};
use crate::screen::run;
use crate::view::LoginView;
use crate::widgets::{primary_button, spinner};

/// Sign-out dialog phases (`docs/design/auth.md` §3.5, §4; official `Sidebar.tsx:193-206`,
/// `MiniDialog.tsx:184-210`). Rendered as the official 440 px centered dialog.
pub(crate) fn dialog<S: 'static>(
    v: &LoginView,
    ap: &AuthPalette,
    lens_mut: fn(&mut S) -> &mut LoginView,
) -> Option<El> {
    let body = match v.auth() {
        AuthState::SigningOutConfirm(_) => col()
            .on_mount(|_s: &mut S, tx: &mut Tx| tx.focus("auth-signout-confirm", true))
            .gap(16.0)
            .child(
                row()
                    .gap(12.0)
                    .items_center()
                    .child(icon(&icons::ALERT_CIRCLE, 28.0).color(ap.caution))
                    .child(text("Logout").font(atype::TITLE).color(ap.text)),
            )
            .child(
                text("Are you sure you want to logout?")
                    .font(atype::SUBTITLE)
                    .color(ap.text_muted)
                    .wrap(),
            )
            .child(
                row()
                    .gap(12.0)
                    .justify_end()
                    .child(dialog_button(
                        ap,
                        "auth-signout-cancel",
                        "Cancel",
                        false,
                        move |s: &mut S, tx: &mut Tx| run(s, lens_mut, vec![AuthEvent::CancelSignOut], tx),
                    ))
                    .child(dialog_button(
                        ap,
                        "auth-signout-confirm",
                        "Logout",
                        true,
                        move |s: &mut S, tx: &mut Tx| run(s, lens_mut, vec![AuthEvent::ConfirmSignOut], tx),
                    )),
            ),
        AuthState::SigningOutInProgress(_) => col()
            .key("auth-signing-out")
            .role("status")
            .focusable(true)
            .on_mount(|_s: &mut S, tx: &mut Tx| tx.focus("auth-signing-out", true))
            .gap(16.0)
            .child(
                row()
                    .gap(12.0)
                    .items_center()
                    .child(spinner(ap.primary))
                    .child(text("Logging out…").font(atype::TITLE).color(ap.text)),
            )
            .child(
                text("Removing this device's saved photos and session.")
                    .font(atype::SUBTITLE)
                    .color(ap.text_muted)
                    .wrap(),
            ),
        AuthState::SignOutNotAdmitted(_) => col()
            .key("auth-signout-not-admitted")
            .on_mount(|_s: &mut S, tx: &mut Tx| tx.focus("auth-signout-keep-signed-in", true))
            .gap(16.0)
            .child(
                row()
                    .gap(12.0)
                    .items_center()
                    .child(icon(&icons::ALERT_CIRCLE, 28.0).color(ap.caution))
                    .child(text("Logout didn't start").font(atype::TITLE).color(ap.text)),
            )
            .child(
                text("Ente couldn't start logging out. Your session is still active.")
                    .font(atype::SUBTITLE)
                    .color(ap.text_muted)
                    .wrap(),
            )
            .child(
                row()
                    .gap(12.0)
                    .justify_end()
                    .child(dialog_button(
                        ap,
                        "auth-signout-keep-signed-in",
                        "Keep signed in",
                        false,
                        move |s: &mut S, tx: &mut Tx| run(s, lens_mut, vec![AuthEvent::CancelSignOut], tx),
                    ))
                    .child(dialog_button(
                        ap,
                        "auth-signout-not-admitted-retry",
                        "Try again",
                        false,
                        move |s: &mut S, tx: &mut Tx| run(s, lens_mut, vec![AuthEvent::Retry], tx),
                    )),
            ),
        AuthState::SignOutFailed => col()
            .key("auth-signout-failed")
            .gap(16.0)
            .child(
                row()
                    .gap(12.0)
                    .items_center()
                    .child(icon(&icons::ALERT_CIRCLE, 28.0).color(ap.warning))
                    .child(text("Logout didn't finish").font(atype::TITLE).color(ap.text)),
            )
            .child(
                text("Some local data or your session may not have been removed yet.")
                    .font(atype::SUBTITLE)
                    .color(ap.text_muted)
                    .wrap(),
            )
            .on_mount(|_s: &mut S, tx: &mut Tx| tx.focus("auth-signout-retry", true))
            .child(primary_button(
                ap,
                "auth-signout-retry",
                "Try again",
                false,
                false,
                move |s: &mut S, tx: &mut Tx| run(s, lens_mut, vec![AuthEvent::Retry], tx),
            )),
        AuthState::Booting
        | AuthState::Email(_)
        | AuthState::EmailCode { .. }
        | AuthState::Password { .. }
        | AuthState::SecondFactor(_)
        | AuthState::PasskeyWaiting { .. }
        | AuthState::Recovery { .. }
        | AuthState::RecoveryHelp { .. }
        | AuthState::ChangePassword { .. }
        | AuthState::Busy { .. }
        | AuthState::Failed { .. }
        | AuthState::SignedIn(_)
        | AuthState::BootFailed { .. } => return None,
    };
    Some(body)
}

pub(crate) fn page<S: 'static>(ap: &AuthPalette, body: El, lens_mut: fn(&mut S) -> &mut LoginView) -> El {
    col()
        .key("auth-signout-page")
        .w_full()
        .h_full()
        .fill(ap.root)
        .center()
        .padding(40.0)
        .child(
            col()
                .key("auth-signout-dialog")
                .w_full()
                .max_w(440.0)
                .gap(24.0)
                .padding(32.0)
                .radius(24.0)
                .fill(ap.card)
                .modal_trap()
                // The modal scope stops key previews above this card, so Escape is heard
                // here: Back cancels confirmation/refusal and is inert while cleanup runs.
                .on_key_preview(crate::screen::esc_to_back(lens_mut))
                .child(body),
        )
}

fn dialog_button<S: 'static>(
    ap: &AuthPalette,
    key: &'static str,
    label: &'static str,
    danger: bool,
    on_press: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    el().key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .min_w(104.0)
        .h(44.0)
        .px(20.0)
        .radius(20.0)
        .center()
        .fill(if danger { ap.warning } else { ap.field })
        .border(1.0, if danger { ap.warning } else { ap.stroke })
        .hover_fill(if danger { ap.warning } else { ap.field_disabled })
        .focus_ring(1.0, 2.0, ap.primary)
        .child(
            text(label)
                .font(atype::BODY)
                .color(if danger { Color::WHITE } else { ap.text }),
        )
        .press_on_return()
        .on_press_tx(on_press)
}
