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
//! confirm); the album surface follows `web/apps/photos/src/components/
//! CollectionSelector.tsx` (600 wide, "Upload to album" title, a "New album"
//! entry above the existing albums).
//!
//! Deliberate simplifications (presentation only; the machine is the
//! contract): no draggable minimized snackbar (the machine has no minimized
//! state, so the dialog stays open), no album cover art (covers need engine
//! pixels the panel must not fetch; rows show the name and item count
//! instead), and no search/category tabs in the album list (the slice brief
//! scopes the surface to existing albums plus the "New album" entry).

use ente_ui::tokens::{Palette, radius, type_};
use rune::color::srgb_decode;
use rune::{Color, El, Tx, col, el, row, text};

use crate::machine::{UploadUiEffect, UploadUiEvent, UploadUiState};
use crate::progress::Phase;
use crate::step::step;

/// One existing album the shell offers for the upload destination. The
/// collection-choice surface rendering these rows lands in slice U2b; the
/// shell maps its album machine into this shape.
#[derive(Clone, Debug, PartialEq)]
pub struct AlbumOption {
    pub id: i64,
    pub name: String,
    pub file_count: u64,
}

/// Feature-owned upload view state: the session machine and the effect
/// outbox the shell link drains. (The new-album name buffer lands with the
/// choice surface in slice U2b.)
pub struct UploadPanel {
    state: UploadUiState,
    effects: Vec<UploadUiEffect>,
}

impl UploadPanel {
    /// An idle panel with an empty effect outbox.
    pub fn new() -> Self {
        Self {
            state: UploadUiState::default(),
            effects: Vec::new(),
        }
    }

    /// The session machine state the view renders.
    pub fn state(&self) -> &UploadUiState {
        &self.state
    }

    /// Runs one event through the real [`step`](crate::step::step) and queues
    /// its effects for [`take_effects`](Self::take_effects).
    pub fn dispatch(&mut self, event: UploadUiEvent) {
        let effects = step(&mut self.state, event);
        self.effects.extend(effects);
    }

    /// Drains the queued [`UploadUiEffect`]s in dispatch order.
    pub fn take_effects(&mut self) -> Vec<UploadUiEffect> {
        std::mem::take(&mut self.effects)
    }
}

impl Default for UploadPanel {
    fn default() -> Self {
        Self::new()
    }
}

/// The dismissal the scrim click and Escape share: one handler, so Escape can
/// never double-fire with a click (Rune routes modal Escape to the same
/// dismiss at `crates/rune/src/runtime/input/focus/keys.rs:75-83`).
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
/// `UploadProgress` renders null when closed, `UploadProgress.tsx:33-37`)
/// and while choosing (the choice surface lands in slice U2b).
/// `_albums` feeds that future surface; the shell maps its album machine
/// into [`AlbumOption`] (id, name, item count).
pub fn view<S: 'static>(
    panel: &UploadPanel,
    // The choice surface (slice U2b) renders the album list; until then the
    // parameter is unused by construction.
    _albums: &[AlbumOption],
    p: &Palette,
    dark: bool,
    lens_mut: fn(&mut S) -> &mut UploadPanel,
    window: (f32, f32),
) -> Option<El> {
    let (w, h) = window;
    let card = match panel.state() {
        UploadUiState::Idle { .. } => return None,
        // The collection-choice surface lands in slice U2b; until then the
        // choice state mounts no panel (never an implicit half-panel).
        UploadUiState::ChoosingCollection { .. } => return None,
        UploadUiState::Uploading { files, .. } => {
            crate::progress::dialog::<S>(p, dark, &Phase::Active, files, lens_mut, w)
        }
        UploadUiState::ConfirmingStop { files, .. } => {
            crate::progress::dialog::<S>(p, dark, &Phase::Active, files, lens_mut, w)
        }
        UploadUiState::Cancelling { files, .. } => {
            crate::progress::dialog::<S>(p, dark, &Phase::Stopping, files, lens_mut, w)
        }
        UploadUiState::Done { files, .. } => {
            crate::progress::dialog::<S>(p, dark, &Phase::Finished, files, lens_mut, w)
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

/// Secondary footer button: quiet fill, same 52 pt box.
pub(crate) fn quiet_button<S: 'static>(
    p: &Palette,
    key: &'static str,
    label: &str,
    event: UploadUiEvent,
    lens_mut: fn(&mut S) -> &mut UploadPanel,
) -> El {
    footer_button::<S>(p, key, label, FooterKind::Quiet, true, event, lens_mut)
}
