//! Stop-confirmation dialog over the progress panel.
//!
//! `StopUploadConfirmationDialog.tsx:28-117` at rev `82415edd`: 488 wide,
//! "Stop uploads?" title, the resume message (`stop_uploads_resume_message`),
//! completed/skipped/failed counts and the danger "Stop uploads" confirm.
//! Backdrop click, Escape and the close control dismiss (`StopDismissed`);
//! confirm dispatches `StopConfirmed`, which the machine turns into the
//! `CancelSession` effect.

use ente_ui::tokens::{Palette, type_};
use rune::{Color, El, Tx, col, el, row, text};

use crate::machine::{UploadFileUi, UploadUiEvent};
use crate::progress::Counts;
use crate::view::{FooterKind, UploadPanel, card, footer_button, header};

/// The stop dialog pinned over the progress card (`stopConfirmationPaperSx`:
/// `min(488px, calc(100svw - 32px))`, radius 20). `files` is the
/// `ConfirmingStop` session the dialog confirms over.
pub(crate) fn overlay<S: 'static>(
    p: &Palette,
    dark: bool,
    files: &[UploadFileUi],
    lens_mut: fn(&mut S) -> &mut UploadPanel,
    w: f32,
    h: f32,
) -> El {
    let card_w = 488.0_f32.min((w - 32.0).max(0.0));
    // Backdrop click and Escape dismiss through the same event the panel's
    // own dismissal maps to, so a double route stays a harmless no-op.
    let dismiss = move |s: &mut S, _tx: &mut Tx| {
        lens_mut(s).dispatch(UploadUiEvent::StopDismissed);
    };
    // The stacked dialog dims the panel behind it, like the official nested
    // `Dialog` backdrop over the progress dialog.
    let dim = if dark {
        Color::BLACK.alpha(0.45)
    } else {
        Color {
            r: 1.0,
            g: 1.0,
            b: 1.0,
            a: 0.45,
        }
    };
    el().key("upload-stop-scrim")
        .absolute(0.0, 0.0)
        .size(w, h)
        .fill(dim)
        .center()
        .child(
            card(p, dark, "upload-stop-dialog", card_w)
                .modal_tx(true, dismiss)
                .role("dialog")
                .label("Stop uploads?")
                .child(header::<S>(p, "Stop uploads?", UploadUiEvent::StopDismissed, lens_mut))
                .child(
                    text("You can upload later, we'll skip already uploaded items.")
                        .font(type_::SMALL)
                        .color(p.text_muted)
                        .wrap(),
                )
                .child(counts_row(p, files))
                .child(footer_button::<S>(
                    p,
                    "upload-confirm-stop",
                    "Stop uploads",
                    FooterKind::Danger,
                    true,
                    UploadUiEvent::StopConfirmed,
                    lens_mut,
                ))
                .child(footer_button::<S>(
                    p,
                    "upload-keep-uploading",
                    "Keep uploading",
                    FooterKind::Quiet,
                    true,
                    UploadUiEvent::StopDismissed,
                    lens_mut,
                )),
        )
}

fn counts_row(p: &Palette, files: &[UploadFileUi]) -> El {
    let counts = Counts::of(files);
    row()
        .key("upload-stop-counts")
        .w_full()
        .gap(10.0)
        .child(count_tile(p, "Completed", counts.completed))
        .child(count_tile(p, "Skipped", counts.skipped))
        .child(count_tile(p, "Failed", counts.failed))
}

fn count_tile(p: &Palette, label: &str, value: usize) -> El {
    col()
        .role("status")
        .label(format!("{label}: {value}"))
        .grow(1.0)
        .min_w(0.0)
        .gap(4.0)
        .padding(12.0)
        .radius(16.0)
        .fill(p.paper)
        .child(text(label).font(type_::MINI).color(p.text_muted).truncate())
        .child(text(value.to_string()).font(type_::SMALL).color(p.text))
}
