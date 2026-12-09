//! Upload session panel: feature-owned view state over [`UploadUiState`].
//!
//! The shell owns one [`UploadPanel`]; the view dispatches [`UploadUiEvent`]s
//! into it through the real [`step`](crate::step::step) and queues the
//! resulting [`UploadUiEffect`]s for the shell link (wiring slice U4) to
//! drain with [`take_effects`](UploadPanel::take_effects). Nothing here
//! performs I/O: engine answers arrive as `EngineReply` events from the
//! shell's poll, and the panel never touches the network, disk or a runtime.
//!
//! Layout follows the official upload surfaces at rev `82415edd`:
//! `web/packages/gallery/components/upload-progress/UploadProgressDialog.tsx`
//! (714 wide, radius 20, header + summary + per-file rows + footer),
//! `UploadProgressDetails.tsx` (stat tiles, per-file status rows, retry/close),
//! `UploadFileList.tsx` (60 pt rows, file-type glyph by extension, reason
//! text) and `StopUploadConfirmationDialog.tsx` (488 wide, counts, danger
//! confirm). The album-choice surface lands in slice U2b.
//!
//! Deliberate simplifications (presentation only; the machine is the
//! contract): no draggable minimized snackbar (the machine has no minimized
//! state), and no album cover art (covers need engine pixels the panel must
//! not fetch).

use std::collections::BTreeMap;

use ente_ui::tokens::{Palette, radius, type_};
use ente_upload::JobId;
use rune::color::srgb_decode;
use rune::{Color, El, TextEdit, Tx, col, el, row, text};

use crate::machine::{FileUiState, UploadUiEffect, UploadUiEvent, UploadUiState};
use crate::progress::{Phase, percent};
use crate::step::step;

/// One existing album the shell offers for the upload destination.
/// Only user-owned albums ever reach the choice surface (see
/// [`view()`]): shared albums stay out until shared-album upload lands,
/// a recorded parity gap.
#[derive(Clone, Debug, PartialEq)]
pub struct AlbumOption {
    pub id: i64,
    pub name: String,
    pub file_count: u64,
}

/// Feature-owned upload view state: the session machine, the effect outbox
/// the shell link drains, and display-only per-file high-water marks (see
/// [`session_percent`](UploadPanel::session_percent)). The marks never gate
/// a transition; `step` alone decides state.
pub struct UploadPanel {
    state: UploadUiState,
    name: TextEdit,
    effects: Vec<UploadUiEffect>,
    floors: BTreeMap<JobId, u64>,
}

impl UploadPanel {
    /// An idle panel with an empty album-name buffer.
    pub fn new() -> Self {
        Self {
            state: UploadUiState::default(),
            name: TextEdit::new(""),
            effects: Vec::new(),
            floors: BTreeMap::new(),
        }
    }

    /// The session machine state the view renders.
    pub fn state(&self) -> &UploadUiState {
        &self.state
    }

    /// Runs one event through the real [`step`](crate::step::step), queues
    /// its effects for [`take_effects`](Self::take_effects), and syncs the
    /// display floors to the new state.
    pub fn dispatch(&mut self, event: UploadUiEvent) {
        let effects = step(&mut self.state, event);
        self.effects.extend(effects);
        self.sync_floors();
        // The name buffer belongs to the choice surface: leaving it clears
        // the field for the next session, so a stale name can never arm
        // Create (or submit on Enter) for an unrelated upload. `Failed`
        // stays in `ChoosingCollection`, so a failed create keeps the typed
        // name for retry.
        if !matches!(self.state, UploadUiState::ChoosingCollection { .. }) && !self.name.text.is_empty() {
            self.name.replace_text("");
        }
    }

    /// Drains the queued [`UploadUiEffect`]s in dispatch order.
    pub fn take_effects(&mut self) -> Vec<UploadUiEffect> {
        std::mem::take(&mut self.effects)
    }

    /// The new-album name buffer (view state; submitted with `NewAlbumNamed`).
    pub fn name_text(&self) -> &str {
        &self.name.text
    }

    /// Replaces the new-album name buffer (tests and scene fixtures).
    pub fn set_name(&mut self, name: &str) {
        self.name.replace_text(name);
    }

    /// The name buffer the choice view renders.
    pub(crate) fn name_edit(&self) -> &TextEdit {
        &self.name
    }

    /// The name buffer the choice view edits.
    pub fn name_edit_mut(&mut self) -> &mut TextEdit {
        &mut self.name
    }

    /// Session aggregate percent, 0–100, file-count weighted like the
    /// official bar (`upload-manager.ts:264-275`). Per-file sizes are
    /// deliberately *not* used: the UI state carries only the current
    /// stage's bytes, which re-base every stage, so byte totals would rewind
    /// the bar. Per-file floors keep it monotone; settled files count full
    /// weight. Empty sessions report 0.
    pub fn session_percent(&self) -> u64 {
        let files = match &self.state {
            UploadUiState::Uploading { files, .. }
            | UploadUiState::ConfirmingStop { files, .. }
            | UploadUiState::Cancelling { files, .. }
            | UploadUiState::Done { files, .. } => files,
            UploadUiState::Idle { .. } | UploadUiState::ChoosingCollection { .. } => return 0,
        };
        if files.is_empty() {
            return 0;
        }
        let mut sum = 0u64;
        for file in files {
            sum += match &file.state {
                FileUiState::Pending => 0,
                FileUiState::Uploading { done, total, .. } => {
                    let live = percent(*done, *total);
                    self.floors.get(&file.job).copied().unwrap_or(0).max(live)
                }
                // Every settled file counts at full weight toward session
                // completion, whatever its outcome; success and failure are
                // reported separately by the counts, as officially.
                _ => 100,
            };
        }
        sum / files.len() as u64
    }

    /// Syncs display floors to the post-step state: drops floors for jobs no
    /// longer present and for files back at `Pending` (a retry restarts the
    /// file honestly); ratchets the rest.
    fn sync_floors(&mut self) {
        let live: Vec<(JobId, Option<u64>)> = match &self.state {
            UploadUiState::Uploading { files, .. }
            | UploadUiState::ConfirmingStop { files, .. }
            | UploadUiState::Cancelling { files, .. }
            | UploadUiState::Done { files, .. } => files
                .iter()
                .map(|file| {
                    let current = match &file.state {
                        FileUiState::Uploading { done, total, .. } => Some(percent(*done, *total)),
                        _ => None,
                    };
                    (file.job, current)
                })
                .collect(),
            UploadUiState::Idle { .. } | UploadUiState::ChoosingCollection { .. } => Vec::new(),
        };
        self.floors
            .retain(|job, _| live.iter().any(|(live_job, _)| live_job == job));
        for (job, current) in live {
            match current {
                Some(pct) => {
                    self.floors
                        .entry(job)
                        .and_modify(|floor| *floor = (*floor).max(pct))
                        .or_insert(pct);
                }
                None => {
                    self.floors.remove(&job);
                }
            }
        }
    }
}

impl Default for UploadPanel {
    fn default() -> Self {
        Self::new()
    }
}

/// The dismissal the scrim click and Escape share (Rune routes modal
/// Escape to the same dismiss at `focus/keys.rs:75-83`; one handler, so no
/// double-fire).
fn dismiss_event(state: &UploadUiState) -> Option<UploadUiEvent> {
    match state {
        UploadUiState::Idle { .. } => None,
        UploadUiState::ChoosingCollection { .. } => Some(UploadUiEvent::CollectionSelectorCancelled),
        UploadUiState::Uploading { .. } => Some(UploadUiEvent::CancelRequested),
        UploadUiState::ConfirmingStop { .. } => Some(UploadUiEvent::StopDismissed),
        UploadUiState::Cancelling { .. } => None,
        UploadUiState::Done { .. } => Some(UploadUiEvent::CloseRequested),
    }
}

/// The upload panel over the shell: `None` while idle (the official
/// `UploadProgress` renders null when closed, `UploadProgress.tsx:33-37`).
/// `albums` feeds the collection-choice surface and must contain only
/// user-owned albums: the panel lists exactly what it is given, and
/// shared-album upload is deferred (recorded parity gap), so the shell maps
/// its album machine with shared collections filtered out (owned kinds
/// only: plain albums, shared-by-me, and uncategorized; never favourites,
/// shared-with-me, or hidden).
pub fn view<S: 'static>(
    panel: &UploadPanel,
    albums: &[AlbumOption],
    p: &Palette,
    dark: bool,
    lens_mut: fn(&mut S) -> &mut UploadPanel,
    window: (f32, f32),
) -> Option<El> {
    let (w, h) = window;
    let overall = panel.session_percent();
    let card = match panel.state() {
        UploadUiState::Idle { .. } => return None,
        UploadUiState::ChoosingCollection { phase, .. } => {
            crate::choice::dialog::<S>(panel, albums, p, dark, phase, lens_mut, w)
        }
        UploadUiState::Uploading { files, .. } => {
            crate::progress::dialog::<S>(p, dark, &Phase::Active, files, overall, lens_mut, w)
        }
        UploadUiState::ConfirmingStop { files, .. } => {
            crate::progress::dialog::<S>(p, dark, &Phase::Active, files, overall, lens_mut, w)
        }
        UploadUiState::Cancelling { files, .. } => {
            crate::progress::dialog::<S>(p, dark, &Phase::Stopping, files, overall, lens_mut, w)
        }
        UploadUiState::Done { files, .. } => {
            crate::progress::dialog::<S>(p, dark, &Phase::Finished, files, overall, lens_mut, w)
        }
    };
    let dismiss = move |s: &mut S, _tx: &mut Tx| {
        if let Some(event) = dismiss_event(lens_mut(s).state()) {
            lens_mut(s).dispatch(event);
        }
    };
    // The stop dialog opens on its confirm control; every other dialog opens
    // on its close control (the choice dialog opens on its name field in
    // U2b), so Escape and Tab start from a stable point.
    let focus = match panel.state() {
        UploadUiState::ChoosingCollection { .. } => "upload-album-name",
        UploadUiState::ConfirmingStop { .. } => "upload-confirm-stop",
        UploadUiState::Idle { .. }
        | UploadUiState::Uploading { .. }
        | UploadUiState::Cancelling { .. }
        | UploadUiState::Done { .. } => "upload-close",
    };
    let mut scrim_el = el()
        .key("upload-scrim")
        .absolute(0.0, 0.0)
        .size(w, h)
        .fill(scrim(dark))
        .center()
        .child(
            card.modal_tx(true, dismiss)
                .on_mount(move |_: &mut S, tx: &mut Tx| tx.focus(focus, true)),
        );
    // The stop dialog floats above the panel at window level (absolute), so
    // its own backdrop covers the panel without moving it.
    if let UploadUiState::ConfirmingStop { files, .. } = panel.state() {
        scrim_el = scrim_el.child(crate::stop::overlay::<S>(p, dark, files, lens_mut, w, h));
    }
    Some(scrim_el)
}

/// The dimmed backdrop the dialog floats over (the shortcuts overlay uses the
/// same scrim, `features/ente-feature-viewer/src/shortcuts.rs`).
pub(crate) fn scrim(dark: bool) -> Color {
    if dark {
        Color::BLACK.alpha(0.65)
    } else {
        Color {
            r: 1.0,
            g: 1.0,
            b: 1.0,
            a: 0.75,
        }
    }
}

/// A dialog card at an explicit width: 714 for progress
/// (`UploadProgressDialog.tsx:222-234`), 600 for the album choice
/// (`CollectionSelector.tsx:218-227`), 488 for the stop confirm
/// (`StopUploadConfirmationDialog.tsx:141-153`). Radius 20 throughout.
pub(crate) fn card(p: &Palette, dark: bool, key: &'static str, width: f32) -> El {
    col()
        .key(key)
        .w(width)
        .max_h(646.0)
        .gap(20.0)
        .padding(20.0)
        .pb(28.0)
        .radius(radius::DIALOG)
        .fill(if dark { p.paper } else { p.shell })
}

/// Dialog header: title plus the close control (`UploadProgressDialog.tsx:72-106`).
/// The close key is the mount-focus target, so every dialog keeps one.
pub(crate) fn header<S: 'static>(
    p: &Palette,
    title: &str,
    on_close: UploadUiEvent,
    lens_mut: fn(&mut S) -> &mut UploadPanel,
) -> El {
    row()
        .key("upload-header")
        .w_full()
        .items_center()
        .justify_between()
        .child(text(title).font(type_::H5).color(p.text).truncate())
        .child(
            el().key("upload-close")
                .role("button")
                .label("Close")
                .focusable(true)
                .press_on_return()
                .on_press(move |s: &mut S| lens_mut(s).dispatch(on_close.clone()))
                .size(38.0, 38.0)
                .radius(19.0)
                .center()
                .fill(p.fill_faint)
                .hover_fill(p.fill_faint_hover)
                .focus_ring(1.0, 2.0, p.accent)
                // No close glyph in `ente-ui` icons; the multiplication sign
                // renders in Inter where icon fonts may not load headless.
                .child(text("\u{d7}").font(type_::H5).color(p.text_muted)),
        )
}

/// Progress green and skipped blue are official stat colours, not theme
/// tokens (`upload-progress-stats.ts:47-51`: completed `#08c225`, skipped
/// `#2c83ff` in both appearances). The local helper mirrors
/// `crates/ente-ui/src/tokens.rs` instead of adding a token outside this
/// slice's files.
fn srgb(rgb: u32) -> Color {
    let channel = |shift: u32| srgb_decode((((rgb >> shift) & 0xff) as u8) as f32 / 255.0);
    Color {
        r: channel(16),
        g: channel(8),
        b: channel(0),
        a: 1.0,
    }
}

pub(crate) fn completed_green() -> Color {
    srgb(0x08c225)
}

pub(crate) fn skipped_blue() -> Color {
    srgb(0x2c83ff)
}

/// Footer button kind: quiet fill for Stop/Close/Keep uploading, photos
/// green for Create album/Retry failed uploads, danger for Stop uploads.
#[derive(Clone, Copy)]
pub(crate) enum FooterKind {
    Quiet,
    Primary,
    Danger,
}
/// Primary footer button (52 tall, radius 20; `UploadProgressDetails.tsx:429-441`).
pub(crate) fn footer_button<S: 'static>(
    p: &Palette,
    key: &'static str,
    label: &str,
    kind: FooterKind,
    enabled: bool,
    event: UploadUiEvent,
    lens_mut: fn(&mut S) -> &mut UploadPanel,
) -> El {
    // Like the auth buttons, an inactive button takes no press handler at
    // all (`widgets.rs: primary_button`): `disabled` alone must never be the
    // only guard on a state transition.
    let (fill, ink) = match kind {
        FooterKind::Quiet => (p.fill_faint, p.text),
        FooterKind::Primary => (completed_green(), Color::WHITE),
        FooterKind::Danger => (p.danger, Color::WHITE),
    };
    let button = el()
        .key(key)
        .role("button")
        .label(label)
        .focusable(enabled)
        .disabled(!enabled)
        .w_full()
        .h(52.0)
        .radius(radius::BUTTON)
        .center()
        .fill(if enabled { fill } else { p.fill_faint })
        .focus_ring(1.0, 2.0, p.accent)
        .child(
            text(label)
                .font(type_::SMALL_LINE)
                .color(if enabled { ink } else { p.text_faint }),
        );
    if enabled {
        button
            .press_on_return()
            .on_press(move |s: &mut S| lens_mut(s).dispatch(event.clone()))
    } else {
        button
    }
}
