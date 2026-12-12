//! Gallery file-ops dialogs (shell copy of the feature-private MiniDialog shape):
//! official copy at `82415edd`, `translation.json:215-218` and `:32-33,338,1134`.

use ente_feature_hidden::{HiddenOpsEvent, HiddenOpsState};
use ente_feature_trash::machine::{ConfirmKind, FileOpsEvent, FileOpsState};
use ente_ui::icons;
use ente_ui::tokens::{Palette, radius, type_};
use rune::{Color, El, col, el, icon, row, text};

use crate::{Section, State};

/// The gallery ops dialog when the machine awaits the user (confirm or failure).
pub(crate) fn gallery_ops_dialog(s: &State, p: &Palette) -> Option<El> {
    match &s.gallery_ops {
        FileOpsState::Confirming { kind, files, .. } => {
            let count = files.len();
            let (title, message, confirm) = match kind {
                ConfirmKind::MoveToTrash if count == 1 => (
                    format!("Delete {count} item?"),
                    "This item will be deleted from all albums. You can recover it from Trash.".to_owned(),
                    "Move to trash",
                ),
                ConfirmKind::MoveToTrash => (
                    format!("Delete {count} items?"),
                    "These items will be deleted from all albums. You can recover them from Trash.".to_owned(),
                    "Move to trash",
                ),
                ConfirmKind::DeletePermanently => (
                    "Delete immediately?".to_owned(),
                    "Selected files will be permanently deleted from your Ente account.".to_owned(),
                    "Delete",
                ),
            };
            Some(panel(
                "gallery-ops-confirm",
                &title,
                &message,
                "Cancel",
                FileOpsEvent::ConfirmDismissed,
                confirm,
                FileOpsEvent::ConfirmAccepted,
                true,
                p,
            ))
        }
        FileOpsState::Failed { .. } => Some(panel(
            "gallery-ops-failed",
            "Something went wrong",
            "Something went wrong, please try again",
            "Cancel",
            FileOpsEvent::FailureDismissed,
            "Try again",
            FileOpsEvent::RetryRequested,
            false,
            p,
        )),
        FileOpsState::Idle { .. } | FileOpsState::ChoosingDestination { .. } | FileOpsState::Pending { .. } => None,
    }
}

/// Centered MiniDialog-shaped panel (440 pt, `MiniDialog.tsx:184-210`).
#[expect(clippy::too_many_arguments)] // reason: one dialog builder's plain props, mirroring the feature's panel
fn panel(
    key: &str,
    title: &str,
    message: &str,
    dismiss_label: &str,
    dismiss: FileOpsEvent,
    confirm_label: &str,
    confirm: FileOpsEvent,
    danger: bool,
    p: &Palette,
) -> El {
    let dismiss_modal = dismiss.clone();
    el().key(key)
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(Color::BLACK.alpha(0.5))
        .backdrop_blur(30.0)
        .center()
        .child(
            col()
                .key(format!("{key}-panel"))
                .role("dialog")
                .label(title.to_owned())
                .modal_tx(true, move |s: &mut State, _: &mut rune::Tx| {
                    crate::trash_link::step_gallery_ops(s, dismiss_modal.clone());
                })
                .w_full()
                .max_w(440.0)
                .gap(16.0)
                .padding(24.0)
                .radius(radius::DIALOG)
                .fill(p.paper2)
                .child(
                    row()
                        .gap(12.0)
                        .items_center()
                        .child(icon(&icons::ALERT_CIRCLE, 28.0).color(if danger { p.danger } else { p.text_muted }))
                        .child(text(title.to_owned()).font(type_::H6).color(p.text)),
                )
                .child(text(message.to_owned()).font(type_::SMALL).color(p.text_muted).wrap())
                .child(
                    row()
                        .gap(12.0)
                        .justify_end()
                        .child(dialog_button(
                            format!("{key}-cancel"),
                            dismiss_label,
                            false,
                            false,
                            *p,
                            dismiss,
                        ))
                        .child(dialog_button(
                            format!("{key}-confirm"),
                            confirm_label,
                            true,
                            danger,
                            *p,
                            confirm,
                        )),
                ),
        )
}

/// One dialog button: the quiet dismiss (`fill_faint`, small) or the 104x44 primary
/// continue (`danger` fill when destructive, accent otherwise; never autofocused).
fn dialog_button(key: String, label: &str, primary: bool, danger: bool, p: Palette, event: FileOpsEvent) -> El {
    let mut button = el()
        .key(key)
        .role("button")
        .label(label.to_owned())
        .focusable(true)
        .press_on_return()
        .radius(if primary { 20.0 } else { radius::BUTTON })
        .focus_ring(1.0, 2.0, p.accent)
        .on_press(move |s: &mut State| {
            crate::trash_link::step_gallery_ops(s, event.clone());
        });
    button = if primary {
        button
            .min_w(104.0)
            .h(44.0)
            .px(20.0)
            .center()
            .fill(if danger { p.danger } else { p.accent })
            .child(
                text(label.to_owned())
                    .font(type_::BODY)
                    .color(if danger { Color::WHITE } else { p.on_accent }),
            )
    } else {
        button
            .px(16.0)
            .py(8.0)
            .fill(p.fill_faint)
            .hover_fill(p.fill_faint_hover)
            .child(text(label.to_owned()).font(type_::SMALL).color(p.text))
    };
    button
}

/// The hidden ops failure dialog for outside the Hidden section (a Hide
/// started from All): the feature renders its own dialog inside Hidden
/// (`view.rs` ops_dialog), so the shell mirrors that MiniDialog here with
/// Try again / Cancel on the ops machine. Official toasts the failure and
/// keeps the action available (`generic_error`, `translation.json:32-33`).
pub(crate) fn hidden_failed_dialog(s: &State, p: &Palette) -> Option<El> {
    if s.section != Section::Photos || !matches!(s.hidden.ops, HiddenOpsState::Failed { .. }) {
        return None;
    }
    let button = |key: &str, label: &str, primary: bool, event: HiddenOpsEvent| {
        let mut button = el()
            .key(key.to_owned())
            .role("button")
            .label(label.to_owned())
            .focusable(true)
            .press_on_return()
            .radius(if primary { 20.0 } else { ente_ui::tokens::radius::BUTTON })
            .focus_ring(1.0, 2.0, p.accent)
            .on_press(move |s: &mut State| match event {
                HiddenOpsEvent::RetryRequested => {
                    crate::hidden_link::retry_failed(s);
                }
                HiddenOpsEvent::FailureDismissed => {
                    crate::hidden_link::dismiss_failed(s);
                }
                // Only the two failure events above are ever constructed here.
                _ => {}
            });
        button = if primary {
            button.min_w(104.0).h(44.0).px(20.0).center().fill(p.accent).child(
                text(label.to_owned())
                    .font(ente_ui::tokens::type_::BODY)
                    .color(p.on_accent),
            )
        } else {
            button
                .px(16.0)
                .py(8.0)
                .fill(p.fill_faint)
                .hover_fill(p.fill_faint_hover)
                .child(text(label.to_owned()).font(ente_ui::tokens::type_::SMALL).color(p.text))
        };
        button
    };
    Some(
        el().key("hidden-failed")
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .fill(Color::BLACK.alpha(0.5))
            .backdrop_blur(30.0)
            .center()
            .child(
                col()
                    .key("hidden-failed-panel")
                    .role("dialog")
                    .label("Something went wrong".to_owned())
                    .modal_tx(true, move |s: &mut State, _: &mut rune::Tx| {
                        crate::hidden_link::dismiss_failed(s);
                    })
                    .w_full()
                    .max_w(440.0)
                    .gap(16.0)
                    .padding(24.0)
                    .radius(ente_ui::tokens::radius::DIALOG)
                    .fill(p.paper2)
                    .child(
                        row()
                            .gap(12.0)
                            .items_center()
                            .child(icon(&ente_ui::icons::ALERT_CIRCLE, 28.0).color(p.text_muted))
                            .child(
                                text("Something went wrong".to_owned())
                                    .font(ente_ui::tokens::type_::H6)
                                    .color(p.text),
                            ),
                    )
                    .child(
                        text("Something went wrong, please try again".to_owned())
                            .font(ente_ui::tokens::type_::SMALL)
                            .color(p.text_muted)
                            .wrap(),
                    )
                    .child(
                        row()
                            .gap(12.0)
                            .justify_end()
                            .child(button(
                                "hidden-failed-cancel",
                                "Cancel",
                                false,
                                HiddenOpsEvent::FailureDismissed,
                            ))
                            .child(button(
                                "hidden-failed-confirm",
                                "Try again",
                                true,
                                HiddenOpsEvent::RetryRequested,
                            )),
                    ),
            ),
    )
}
