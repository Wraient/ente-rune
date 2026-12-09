//! Shell-side upload wiring: the top bar's Upload button, the native file picker, files
//! dropped on the window, and the full-window drop hint.
//!
//! The session state machine lives in `ente-feature-upload` (`UploadUiState`/`step`); this
//! module only turns user input into its events and runs the effects the shell owns
//! (opening the picker). Every other effect is queued in [`State::upload_effects`] for the
//! engine link (slice U4, `upload_link.rs`) to run on its tick.
//!
//! Sources at ente `82415edd`: `PhotosNavigationShell.tsx:469` (the Upload button is
//! disabled while a session runs), `pages/gallery.tsx:56` and
//! `components/gallery/hooks/use-gallery-uploads.ts:83-88` (a full-window drop target,
//! disabled while uploading, feeding the same upload flow), and
//! `packages/gallery/components/FullScreenDropZone.tsx:75-104` (the hint overlay).

use std::path::PathBuf;

use ente_feature_upload::{UploadPanel, UploadUiEffect, UploadUiEvent, UploadUiState};
use ente_ui::tokens::{Palette, type_};
use rune::{Color, El, FileDialogOptions, Tx, el, text};

use crate::State;

/// Whether the top-bar Upload button starts a session: the machine accepts `UploadRequested`
/// only in `Idle`. `Done` ignores it (the finished panel stays up until Close), so the button
/// is disabled there too rather than pretending a press does something.
pub(crate) fn button_enabled(panel: &UploadPanel) -> bool {
    matches!(panel.state(), UploadUiState::Idle { .. })
}

/// The window takes dropped files only while no upload session is showing; the official
/// dropzone is disabled while `isUploadInProgress()` (`use-gallery-uploads.ts:85`) and a
/// finished panel keeps the drop target off until it is dismissed.
pub(crate) fn accepts_drop(s: &State) -> bool {
    button_enabled(&s.upload)
}

/// Runs one session event through the feature's `step`, executing the shell-owned picker
/// effect and queueing the rest for the engine link.
pub(crate) fn dispatch(s: &mut State, event: UploadUiEvent, tx: &mut Tx) -> bool {
    let before = s.upload.state().clone();
    s.upload.dispatch(event);
    let mut changed = s.upload.state() != &before;
    for effect in s.upload.take_effects() {
        match effect {
            UploadUiEffect::OpenFilePicker => {
                open_picker(tx);
                changed = true;
            }
            effect => {
                s.upload_effects.push(effect);
                changed = true;
            }
        }
    }
    changed
}

/// `UploadUiEffect::OpenFilePicker`: the OS multi-file picker. The official picker accepts
/// any file (`use-file-input.ts:41-52`, no `accept`); Ente decides eligibility per file
/// afterwards (`index.ts:230-241`). Cancel leaves the machine untouched.
fn open_picker(tx: &mut Tx) {
    let options = FileDialogOptions {
        title: "Upload".into(),
        ..FileDialogOptions::default()
    };
    tx.open_files(options, |s: &mut State, result, tx| match result {
        Ok(Some(paths)) => {
            let _ = dispatch(s, UploadUiEvent::PickerChosen { paths }, tx);
        }
        Ok(None) => {}
        Err(error) => log::warn!("upload: the file picker could not open: {error}"),
    });
}

/// Files dropped on the window. The gallery has no open album yet, so every drop goes
/// through the collection selector (`Upload.tsx:556-589`: only a writable active collection
/// uploads directly; otherwise the selector opens).
pub(crate) fn dropped(s: &mut State, files: &[PathBuf], tx: &mut Tx) {
    s.upload_drop_over = false;
    if files.is_empty() {
        return;
    }
    let _ = dispatch(
        s,
        UploadUiEvent::FilesDropped {
            paths: files.to_vec(),
            active_collection: None,
        },
        tx,
    );
}

/// The full-window drop hint while a file drag is over the window
/// (`FullScreenDropZone.tsx:75-104`): a 5 pt accent outline over the `backdrop.base` tint
/// (`theme.ts:155-158,191-194`), blurred 10 px, with the official hint centred in `h3`.
pub(crate) fn drop_overlay(dark: bool, p: &Palette) -> El {
    let backdrop = if dark {
        Color::BLACK.alpha(0.90)
    } else {
        Color::WHITE.alpha(0.92)
    };
    el().key("upload-drop-overlay")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .fill(backdrop)
        .backdrop_blur(10.0)
        .border(5.0, p.accent)
        .center()
        .a11y_hidden()
        .child(text("Drop to backup your files").font(type_::H3).color(p.text))
}

/// Moves effects the panel's own view produced (Close, Retry, Stop, and later the
/// collection choice) into the shell's outbound buffer. The view dispatches through
/// `UploadPanel` directly, so the shell collects its outbox once per poll before the
/// engine link drains the buffer.
pub(crate) fn collect_effects(s: &mut State) {
    s.upload_effects.extend(s.upload.take_effects());
}

/// The engine link's per-frame step: drains [`State::upload_effects`] to
/// `Command::Upload` (the replies arrive through the wiring intercept in
/// `wiring.rs`). Returns whether anything visible changed.
pub(crate) fn link_tick(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    crate::upload_link::tick(s, now, tx)
}
