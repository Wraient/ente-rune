//! Fixture-bindable viewer. No engine, decoder or timer runs here; dispatch returns effects.
use std::rc::Rc;
use std::sync::Arc;

use ente_ui::tokens::{Palette, type_};
use rune::{El, Icon, KeyEvent, Pixels, Tx, el, icon, row, text};

use crate::icons::{CLOSE, NEXT, PREV, ZOOM, ZOOM_OUT};
use crate::input::{PointerEffect, PointerState, drag_event, key_input, pointer_step};
use crate::window_sync::{SyncEvent, WindowFullscreenSync, step_sync};
use crate::{
    FileKind, KeyAction, OpenViewer, OverlayState, SlotState, ViewerEffect, ViewerEvent, ViewerProgress, ViewerState,
    Viewport, ZoomState, fit::FitShow,
};

#[derive(Default)]
pub struct ViewerView {
    pub(crate) state: ViewerState,
    painted: Vec<Pixels>,
    pointer: PointerState,
    /// The window-fullscreen sync machine above. `view` feeds it OS reports
    /// (shared ref is enough: `Cell`); `input`/layout reconcile through it.
    sync: std::cell::Cell<WindowFullscreenSync>,
    /// Close and timer effects from input and layout, for the host's next poll.
    host: Vec<ViewerEffect>,
    /// Where focus goes when input closes the viewer: the opener the host named, else the
    /// closed placeholder (photoswipe-core.ts:196 captures the opener and :261-265 restores it).
    return_focus: Option<String>,
}

impl ViewerView {
    pub fn state(&self) -> &ViewerState {
        &self.state
    }

    /// PaintFull is the only acquisition path. Every dispatch prunes handles whose
    /// corresponding slot is no longer Ready, including close, replacement and eviction.
    pub fn dispatch(&mut self, now: f64, event: ViewerEvent) -> Vec<ViewerEffect> {
        let mut unhandled = Vec::new();
        for effect in crate::step(&mut self.state, now, event) {
            match effect {
                ViewerEffect::PaintFull { pixels, image } => {
                    pixels.set(image.width, image.height, image.pixels);
                    self.painted.push(pixels);
                }
                other => unhandled.push(other),
            }
        }
        self.painted.retain(|pixels| {
            let ready = match &self.state {
                ViewerState::Closed { .. } => false,
                ViewerState::Open(open) => open.slots.iter().any(|slot| {
                    matches!(slot.state, SlotState::Ready { .. }) && Arc::ptr_eq(&slot.pixels.source, &pixels.source)
                }),
            };
            // Rune's previous element tree can retain a clone until the next commit.
            // Release its CPU bytes now, before the runner admits more decoded pixels.
            if !ready {
                pixels.set(0, 0, Vec::new());
            }
            ready
        });
        unhandled
    }

    /// Effects the host runs that input and layout produced since the last call: `Closed`,
    /// `WakeAt`, `CancelWake`, a Retry's `FetchFullFile` and the supersede `CancelFullFile`
    /// (only the source machine's live attempt still retires in the runner), the
    /// leased-lane `DecodeFull` the host sends to the engine's viewer runner, and
    /// `DecodeGeneration` (which only retires the host's own decode records — the
    /// runner floor stays slot-local and is never forwarded).
    /// Names the element that opened the viewer; closing by input returns focus to it.
    pub fn set_return_focus(&mut self, key: String) {
        self.return_focus = Some(key);
    }

    /// Drops a stale opener target after the viewer closes without the input path taking it
    /// (logout, a sync emptying the timeline).
    pub fn clear_return_focus(&mut self) {
        self.return_focus = None;
    }

    /// The pending opener target, for host journeys that check it does not outlive a session.
    pub fn return_focus(&self) -> Option<&str> {
        self.return_focus.as_deref()
    }

    pub fn take_host_effects(&mut self) -> Vec<ViewerEffect> {
        std::mem::take(&mut self.host)
    }

    fn queue_host(&mut self, fx: &[ViewerEffect], tx: &mut Tx) {
        let before = self.host.len();
        for effect in fx {
            match effect {
                ViewerEffect::Closed {
                    index,
                    file_id,
                    opener_index,
                } => self.host.push(ViewerEffect::Closed {
                    index: *index,
                    file_id: *file_id,
                    opener_index: *opener_index,
                }),
                ViewerEffect::WakeAt { deadline, timer } => self.host.push(ViewerEffect::WakeAt {
                    deadline: *deadline,
                    timer: *timer,
                }),
                ViewerEffect::CancelWake { timer } => self.host.push(ViewerEffect::CancelWake { timer: *timer }),
                // A Retry resets its slot and re-admits; the host executes the
                // re-admission against the engine's leased fetch lane.
                ViewerEffect::FetchFullFile { file_id, attempt } => self.host.push(ViewerEffect::FetchFullFile {
                    file_id: *file_id,
                    attempt: *attempt,
                }),
                // A superseded fetch retires in the runner; the host maps it onto
                // the source machine's live attempt.
                ViewerEffect::CancelFullFile { file_id, attempt } => self.host.push(ViewerEffect::CancelFullFile {
                    file_id: *file_id,
                    attempt: *attempt,
                }),
                ViewerEffect::DecodeFull {
                    file_id,
                    attempt,
                    max_bytes,
                    source,
                } => self.host.push(ViewerEffect::DecodeFull {
                    file_id: *file_id,
                    attempt: *attempt,
                    max_bytes: *max_bytes,
                    source: source.clone(),
                }),
                ViewerEffect::DecodeGeneration(generation) => {
                    self.host.push(ViewerEffect::DecodeGeneration(*generation));
                }
                ViewerEffect::PaintFull { .. }
                | ViewerEffect::Resample { .. }
                | ViewerEffect::SetFullscreen(_)
                | ViewerEffect::Rebuild => {}
            }
        }
        // A `live_only` turn runs no follow-up poll on its own.
        if self.host.len() > before {
            tx.request_poll();
        }
    }

    pub fn key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        let input = key_input(ev);
        let ViewerState::Open(open) = &self.state else {
            return false;
        };
        // The Info panel lands in a later slice, so I stays inactive: it can never
        // open an invisible overlay that swallows the other keys. Declined keys
        // return before any reconcile: the machine is untouched, so there is no
        // Rebuild to drop (a declined key after an OS transition converges on the
        // next accepted input or layout instead).
        let action = match crate::map_key(open.overlay, input) {
            None | Some(KeyAction::OpenInfo) => return false,
            Some(action) => action,
        };
        // Reconcile with the window BEFORE reading the chrome: Esc must see
        // the reconciled state, or it re-requests fullscreen while its own
        // earlier request is still unconfirmed (and an OS-initiated exit that
        // has not been reconciled yet reads stale too).
        let pre = self.poll_window_transition(tx);
        let ViewerState::Open(open) = &self.state else {
            return false;
        };
        // Official 82415ed web/packages/gallery/components/viewer/FileViewer.tsx:1219-1225:
        // Chromium consumes the first Esc to exit HTML fullscreen while the
        // viewer stays open; only a second Esc closes it. Match it: Esc in
        // fullscreen exits first (the machine toggles and emits SetFullscreen,
        // which `commit` forwards), Esc windowed closes.
        let event = if matches!(action, KeyAction::CloseViewer) && open.controls.is_fullscreen() {
            ViewerEvent::ToggleFullscreen
        } else {
            ViewerEvent::KeyPressed(input)
        };
        self.commit(event, pre, tx);
        true
    }

    /// Rune owns focus; its Tx queues focus after the current control activation.
    /// The host receives I/O effects separately through dispatch (PR-2 integration).
    pub(crate) fn input(&mut self, event: ViewerEvent, tx: &mut Tx) {
        // Converge with the window before acting: a divergence between the
        // machine and the last OS report becomes the machine state first.
        let pre = self.poll_window_transition(tx);
        self.commit(event, pre, tx);
    }

    /// Dispatch one input event after a reconcile, then run the shared tail:
    /// forward the window request, idle the frame unless something rebuilt,
    /// and park focus on the viewer (or its closed placeholder).
    fn commit(&mut self, event: ViewerEvent, mut fx: Vec<ViewerEffect>, tx: &mut Tx) {
        // Dismissing the `⋯` menu hands focus back to its button (the menu's
        // anchor), with the focus-visible ring only when the keyboard closed
        // it. The menu's fullscreen pick closes the menu the same way: under
        // an open menu the keymap swallows every key, so a ToggleFullscreen
        // with the menu open is always the pick, never the `F` key. The
        // trigger stays mounted (windowed chrome never auto-hides), so focus
        // returns to it instead of the viewer root.
        let menu_open = matches!(
            &self.state,
            ViewerState::Open(open) if matches!(open.overlay, OverlayState::MoreMenu)
        );
        let close_more = matches!(event, ViewerEvent::CloseMoreMenu);
        let menu_pick = matches!(event, ViewerEvent::ToggleFullscreen) && menu_open;
        let ring = (close_more || menu_pick) && tx.by_keys();
        fx.extend(self.dispatch(tx.clock(), event));
        self.queue_host(&fx, tx);
        // The window owns fullscreen: forward the machine's request. The next
        // poll reconciles back if the OS never confirms (see `step_sync`).
        if let Some(fullscreen) = fullscreen_request(&fx) {
            tx.set_full_screen(fullscreen);
        }
        if !fx.iter().any(|e| matches!(e, ViewerEffect::Rebuild)) {
            tx.live_only();
        }
        // Scenes deliberately do not execute fetch/decode/timer/fullscreen effects.
        if close_more || menu_pick {
            tx.focus("viewer-more", ring);
            return;
        }
        if self.state.is_open() {
            tx.focus("viewer", false);
        } else if let Some(key) = self.return_focus.take() {
            tx.focus(key, tx.by_keys());
        } else {
            tx.focus("viewer-closed", false);
        }
    }

    /// Fixture scenes with fullscreen chrome declare the OS assumption
    /// directly: no window stands behind them, so OS reports must not
    /// dislodge their chrome. Real opens start `Unseen` and converge.
    pub(crate) fn assume_window_fullscreen(&self) {
        self.sync.set(WindowFullscreenSync::Assumed);
    }

    /// Feed one OS report into the sync machine. Runs on every view build;
    /// the follow-up itself is dispatched by `poll_window_transition`, which
    /// compares against what the machine shows.
    fn note_window_fullscreen(&self, fullscreen: bool) {
        let (next, _) = step_sync(self.sync.get(), SyncEvent::Observed(fullscreen));
        self.sync.set(next);
    }

    /// Reconcile the machine against the last OS-reported window state, if it
    /// disagrees. Runs at the head of `input` and layout so the machine
    /// converges with the window before acting or measuring. Closed machines
    /// stay silent; matching machines dispatch a no-op the machine ignores,
    /// so there is no rebuild churn.
    fn poll_window_transition(&mut self, tx: &mut Tx) -> Vec<ViewerEffect> {
        let showing = match &self.state {
            ViewerState::Open(open) => open.controls.is_fullscreen(),
            _ => return Vec::new(),
        };
        let (next, follow) = step_sync(self.sync.get(), SyncEvent::Reconcile { showing });
        self.sync.set(next);
        match follow {
            Some(confirmed) => self.dispatch(
                tx.clock(),
                ViewerEvent::WindowFullscreenChanged { fullscreen: confirmed },
            ),
            None => Vec::new(),
        }
    }

    fn image_rect(&self) -> Option<[f32; 4]> {
        let ViewerState::Open(open) = &self.state else {
            return None;
        };
        let (w, h) = open.current_image_dims()?;
        let (pw, ph) = crate::pan_area(open.viewport, open.controls.is_fullscreen());
        let (scale, x, y) = match open.zoom {
            ZoomState::Fit => (crate::fit_scale(w, h, pw, ph), 0.0, 0.0),
            ZoomState::Zoomed { scale, pan_x, pan_y } => (scale, pan_x, pan_y),
        };
        let (w, h) = (w as f32 * scale, h as f32 * scale);
        Some([
            (open.viewport.width - w) * 0.5 + x,
            (open.viewport.height - h) * 0.5 + y,
            w,
            h,
        ])
    }

    fn click(&mut self, at: [f32; 2], touch: bool, tx: &mut Tx) {
        // 82415ed web/packages/gallery/components/viewer/photoswipe-core.ts:149-151.
        let event = if touch || !self.image_contains(at) {
            ViewerEvent::TapBackground
        } else {
            let ViewerState::Open(open) = &self.state else {
                return;
            };
            ViewerEvent::TapImage {
                focal_x: at[0] - open.viewport.width * 0.5,
                focal_y: at[1] - open.viewport.height * 0.5,
            }
        };
        self.input(event, tx);
    }

    fn image_contains(&self, at: [f32; 2]) -> bool {
        self.image_rect()
            .is_some_and(|[x, y, w, h]| at[0] >= x && at[0] <= x + w && at[1] >= y && at[1] <= y + h)
    }
}

/// Whether the toolbar zoom button renders for this slide: zoomable and
/// paintable. An over-limit Ready slide shows only the thumbnail
/// placeholder, so the button stays hidden there.
fn zoom_button_visible(open: &OpenViewer, texture_limit: u32) -> bool {
    open.is_zoomable() && !dims_over_limit(open.current_image_dims(), texture_limit)
}

/// Whether image dims exceed the texture side limit. Pure so tests can
/// pin the gate without mutating the process-global limit.
fn dims_over_limit(dims: Option<(u32, u32)>, limit: u32) -> bool {
    dims.is_some_and(|(w, h)| w > limit || h > limit)
}

/// The window request to forward, if any. Later effects win: at most one
/// window state exists, so a toggle pair collapses to its last word. Pure so
/// tests can pin the extraction; the single call site in `input` applies it
/// to the window (headless-unobservable: headless runs drop the request).
fn fullscreen_request(effects: &[ViewerEffect]) -> Option<bool> {
    effects.iter().rev().find_map(|e| match e {
        ViewerEffect::SetFullscreen(fullscreen) => Some(*fullscreen),
        _ => None,
    })
}

pub(crate) type Lens<S> = Rc<dyn for<'a> Fn(&'a mut S) -> &'a mut ViewerView>;

/// Shared toolbar geometry: the chrome row's origin and content right edge, from
/// which the toolbar lays its buttons out and the `⋯` menu anchors itself, so the
/// menu stays right-aligned under its button if the island math ever changes.
/// Mirrors the `photoswipe.css:836-856` island insets the toolbar below reuses.
pub(crate) struct ToolbarGeometry {
    pub row_x: f32,
    pub row_y: f32,
    pub content_right: f32,
}

pub(crate) fn toolbar_geometry(w: f32) -> ToolbarGeometry {
    // photoswipe.css:836-842,849-856: the chrome keeps the 11/8pt island inset
    // even in fullscreen (no :fullscreen override for the bar); only the #000
    // island surface hides there (:1204-1206), showing the #161616 ground.
    let narrow = w < 450.0;
    let bar_inset = if narrow { 8.0 } else { 11.0 };
    let bar_pad = if narrow { 0.0 } else { 12.0 };
    let (pad_l, pad_r, nudge) = if narrow { (16.0, 8.0, 3.0) } else { (28.0, 16.0, 6.0) };
    let bar_x = bar_inset + bar_pad;
    ToolbarGeometry {
        row_x: bar_x + pad_l,
        row_y: bar_inset + 1.0 + 16.0,
        content_right: w - bar_x - pad_r + nudge,
    }
}

/// Entire viewer root is measured by Rune. No estimated layout coordinates enter input.
///
/// `dark` selects the app palette for the portal surfaces (the `⋯` menu and
/// the Shortcuts dialog render outside the dark-only island, in the app theme):
/// the slide chrome itself always uses the island palette.
pub fn view<S: 'static>(
    v: &ViewerView,
    lens: impl for<'a> Fn(&'a mut S) -> &'a mut ViewerView + 'static,
    touch: bool,
    window_fullscreen: bool,
    dark: bool,
    fit: FitShow,
) -> El {
    // The OS owns fullscreen: feed its reported state into the sync machine.
    // Fixture scenes declare `Assumed` instead, so their chrome stays stable
    // without a window behind them.
    v.note_window_fullscreen(window_fullscreen);
    let lens: Lens<S> = Rc::new(lens);
    let p = ente_ui::tokens::viewer_palette(); // Official island colour-scheme: dark in both themes (photoswipe.css:803-828).
    // The menu and the dialog render outside the island (MUI portals), in the
    // app theme (`colorSchemeSelector: "class"`, `theme.ts:12`).
    let pa = ente_ui::tokens::Palette::for_dark(dark);
    let ViewerState::Open(open) = &v.state else {
        return el()
            .key("viewer-closed")
            .w_full()
            .h_full()
            .focusable(true)
            .fill(p.shell);
    };
    let (w, h) = (open.viewport.width, open.viewport.height);
    // The Fit texture has no zoom/pan geometry yet: zoomed, the existing image path draws.
    let fit = if matches!(open.zoom, ZoomState::Fit) {
        fit
    } else {
        FitShow::Off
    };
    let fullscreen = open.controls.is_fullscreen();
    let narrow = w < 450.0;
    // photoswipe.css:836-842,849-856: the chrome keeps the 11/8pt island inset
    // even in fullscreen (no :fullscreen override for the bar); only the #000
    // island surface hides there (:1204-1206), showing the #161616 ground.
    let bar_inset = if narrow { 8.0 } else { 11.0 };
    let edge = if fullscreen { 0.0 } else { bar_inset };
    let mut root = el()
        .key("viewer")
        .role("dialog")
        .label("Photo viewer")
        .focusable(true)
        .w_full()
        .h_full()
        .fill(p.shell)
        .clip_soft(0.0);
    if !fullscreen {
        root = root.child(
            el().key("viewer-surface")
                .absolute(edge, edge)
                .size((w - 2.0 * edge).max(0.0), (h - 2.0 * edge).max(0.0))
                .radius(20.0)
                .fill(p.bg),
        );
    }
    // Contract (issue #57): Ready pixels fit the texture limit — oversize is
    // the decode lane's job. If one still arrives over-limit (or the per-GPU
    // limit drops below it), show the thumbnail placeholder, never a terminal
    // error: the lane, not the viewer, owns refitting. TODO(#57): route a
    // paint-time placement refusal back for a smaller decode.
    let limit = rune::image::pixels::max_side();
    let unpaintable = open.current_image_dims().is_some_and(|(w, h)| w > limit || h > limit);
    if !unpaintable && let Some(rect) = v.image_rect() {
        if let Some(slot) = open.current_slot()
            && let Some(pixels) = v
                .painted
                .iter()
                .find(|pixels| Arc::ptr_eq(&slot.pixels.source, &pixels.source))
        {
            root = root.child(
                el().key("viewer-image")
                    .absolute(rect[0], rect[1])
                    .size(rect[2], rect[3])
                    .pixels(pixels),
            );
        }
    } else if fit != FitShow::Presented
        && let Some(thumb) = &open.current_item().thumb
    {
        // data-source-core.ts:240-255,334-349: the thumbnail stays visible while
        // full-size loads, laid out at the full-image dims when its aspect ratio
        // matches within 0.1 (blur-up), else at its own dims.
        let (tw, th) = thumb.size();
        let item = open.current_item();
        let (lw, lh) = match (item.width, item.height) {
            (Some(w), Some(h))
                if w > 0 && h > 0 && th > 0 && ((tw as f32 / th as f32) - (w as f32 / h as f32)).abs() < 0.1 =>
            {
                (w, h)
            }
            _ => (tw, th),
        };
        let (pw, ph) = crate::pan_area(open.viewport, open.controls.is_fullscreen());
        let scale = crate::fit_scale(lw, lh, pw, ph);
        root = root.child(
            el().key("viewer-thumb")
                .absolute((w - lw as f32 * scale) * 0.5, (h - lh as f32 * scale) * 0.5)
                .size(lw as f32 * scale, lh as f32 * scale)
                .pixels(thumb),
        );
    }
    if fit != FitShow::Off && open.current_item().kind == FileKind::Image {
        // The current photo's Fit texture draws here, centred in the pan area
        // (photoswipe-core.ts:109-114 padding, :157-172 fit); see fit_gpu.rs.
        let (pw, ph) = crate::pan_area(open.viewport, open.controls.is_fullscreen());
        root = root.child(
            el().key("viewer-fit")
                .absolute((w - pw) * 0.5, (h - ph) * 0.5)
                .size(pw, ph)
                .effect(crate::fit::FIT_MARK),
        );
    }
    let status = if open.current_item().kind != FileKind::Image {
        // translation.json:1046 (unpreviewable_file_message): the upload-flow
        // "File type not supported" (:137) is the wrong source for a viewer
        // slide; PLAN D8 stills scope shows videos/live photos as unpreviewable.
        Some(("This file could not be previewed".to_owned(), None, false))
    } else if fit == FitShow::Presented {
        // The status mirrors download progress (photoswipe-core.ts:1081-1100); a presented
        // photo has finished loading, so none shows.
        None
    } else {
        // Official 82415ed download-progress.ts:4-43 and photoswipe-core.ts:1097-1155:
        // the status words and the percentage are separate elements.
        match open.current_progress() {
            Some(ViewerProgress::Preparing) => Some(("Preparing download".into(), None, false)),
            Some(ViewerProgress::Decrypting) => Some(("Decrypting".into(), None, false)),
            Some(ViewerProgress::Downloading { percentage, .. }) => Some(("Downloading".into(), percentage, false)),
            Some(ViewerProgress::Failed { retryable: true, .. }) => Some(("Couldn't download".into(), None, true)),
            Some(ViewerProgress::Failed { retryable: false, .. }) => {
                Some(("This file could not be previewed".into(), None, false))
            }
            None => None,
        }
    };
    // Official 82415ed photoswipe-core.ts:190 / en-US translation.json:1046:
    // terminal preview errors stay centred on the slide, even with controls hidden.
    let terminal = open.current_item().kind != FileKind::Image
        || matches!(
            open.current_progress(),
            Some(ViewerProgress::Failed { retryable: false, .. })
        );
    if terminal && let Some((label, _, _)) = &status {
        root = root.child(
            el().key("viewer-error")
                .role("alert")
                .label(label)
                .absolute(56.0, h * 0.5 - 40.0)
                .size((w - 112.0).max(0.0), 80.0)
                .center()
                .child(text(label).font(type_::BODY).color(p.text).wrap()),
        );
    }
    if open.controls.is_visible() {
        // 82415ed photoswipe.css:849-856 (bar at inset+1, 60 tall), :925-932
        // (status island) and :1269-1273 (narrow): content starts past the
        // bar's 16/8pt inline padding plus the island's own 12pt (28/16 from
        // the bar edge), 16pt below the bar top; the close button overhangs
        // its side by 6/3pt. Zoom sorts next to the counter/status group
        // (uiElementsData order 6); the `⋯` more button sorts at order 16 and
        // the close button trails (`photoswipe-core.ts:1393-1411` — the Photos
        // app shows no toolbar fullscreen button, only the menu entry).
        let geo = toolbar_geometry(w);
        let mut bar = row()
            .key("viewer-toolbar")
            .absolute(geo.row_x, geo.row_y)
            .size((geo.content_right - geo.row_x).max(0.0), 44.0)
            .items_center()
            .gap(8.0);
        if open.items.len() > 1 {
            bar = bar.child(
                text(format!("{} / {}", open.index + 1, open.items.len()))
                    .key("viewer-counter")
                    .font(if w < 700.0 { type_::MINI } else { type_::SMALL_LINE })
                    .color(p.text_muted),
            );
        }
        if let Some((label, percentage, retry)) = status.filter(|_| !terminal) {
            // photoswipe-core.ts:1097-1155: status words and percentage are
            // separate elements; narrow viewports show only the percentage.
            let show_label = !(narrow && percentage.is_some());
            let mut group = row()
                .shrink()
                .items_center()
                .gap(6.0)
                .child(el().w(1.0).h(20.0).fill(p.divider))
                .child(text("↓").font(type_::SMALL_LINE).color(p.text_muted));
            if show_label {
                group = group.child(
                    text(label)
                        .key("viewer-status")
                        .truncate()
                        .font(if w < 700.0 { type_::MINI } else { type_::SMALL_LINE })
                        .color(p.text_muted),
                );
            }
            if let Some(n) = percentage {
                group = group.child(
                    text(format!("{n}%"))
                        .key("viewer-progress")
                        .font(if w < 700.0 { type_::MINI } else { type_::SMALL_LINE })
                        .color(p.text_muted),
                );
            }
            if retry {
                group = group.child(text("·").font(type_::SMALL_LINE).color(p.text_muted));
            }
            bar = bar.child(group);
            if retry {
                bar = bar.child(button(
                    "viewer-retry",
                    "Retry",
                    None,
                    || ViewerEvent::Retry,
                    lens.clone(),
                    &p,
                ));
            }
        }
        // Zoom sorts next to the counter/status group (order 6), ahead of the
        // spacer that pushes the `⋯` menu and close to the trailing edge
        // (more at order 16; the Photos app shows no toolbar fullscreen
        // button). Hidden while an over-limit Ready slide shows only the
        // placeholder.
        if zoom_button_visible(open, rune::image::pixels::max_side()) {
            bar = bar.child(button(
                "viewer-zoom",
                "Zoom",
                Some(if matches!(open.zoom, ZoomState::Fit) {
                    &ZOOM
                } else {
                    &ZOOM_OUT
                }),
                || ViewerEvent::ToggleZoom,
                lens.clone(),
                &p,
            ));
        }
        bar = bar.child(el().grow(1.0));
        bar = bar
            .child(crate::more_menu::more_button(
                lens.clone(),
                matches!(open.overlay, OverlayState::MoreMenu),
                &p,
            ))
            .child(button(
                "viewer-close",
                "Close",
                Some(&CLOSE),
                || ViewerEvent::Close,
                lens.clone(),
                &p,
            ));
        root = root.child(bar);
        if open.items.len() > 1 {
            if open.items.len() >= 3 || open.index > 0 {
                root = root.child(
                    button(
                        "viewer-prev",
                        "Previous",
                        Some(&PREV),
                        || ViewerEvent::Prev,
                        lens.clone(),
                        &p,
                    )
                    .absolute(edge + 12.0, h * 0.5 - 22.0)
                    .size(44.0, 44.0)
                    .fill(p.rail_button.alpha(0.3)),
                );
            }
            if open.items.len() >= 3 || open.index + 1 < open.items.len() {
                root = root.child(
                    button(
                        "viewer-next",
                        "Next",
                        Some(&NEXT),
                        || ViewerEvent::Next,
                        lens.clone(),
                        &p,
                    )
                    .absolute(w - edge - 56.0, h * 0.5 - 22.0)
                    .size(44.0, 44.0)
                    .fill(p.rail_button.alpha(0.3)),
                );
            }
        }
    }
    // The Shortcuts dialog floats over the slide (FileViewer.tsx:1956: the MUI
    // Dialog over the PhotoSwipe slide), rendered exactly when the machine holds it.
    if open.overlay == OverlayState::Shortcuts {
        root = root.child(crate::shortcuts::overlay(lens.clone(), w, h, dark, &pa));
    }
    // The `⋯` menu floats below its toolbar button, right-aligned
    // (`FileViewer.tsx:1854-1859`: `anchorEl={moreMenuAnchorEl}`), same gate.
    if open.overlay == OverlayState::MoreMenu {
        root = root.child(crate::more_menu::menu(
            lens.clone(),
            w,
            open.controls.is_fullscreen(),
            &pa,
        ));
    }
    bind(root, lens, touch)
}

pub(crate) fn button<S: 'static>(
    key: &'static str,
    label: &str,
    glyph: Option<&'static Icon>,
    make: fn() -> ViewerEvent,
    lens: Lens<S>,
    p: &Palette,
) -> El {
    el().key(key)
        .role("button")
        .press_on_return()
        .label(label)
        .help(label)
        .focusable(true)
        .size(38.0, 38.0)
        .radius(12.0)
        .hover_fill(p.rail_button_hover)
        .focus_ring(1.0, 2.0, p.accent)
        .center()
        .child(glyph.map_or_else(
            || text(label).font(type_::SMALL_LINE).color(p.text),
            |g| icon(g, 24.0).color(p.text),
        ))
        .on_press_tx(move |s: &mut S, tx| lens(s).input(make(), tx))
}

fn bind<S: 'static>(root: El, lens: Lens<S>, touch: bool) -> El {
    let double = lens.clone();
    let (layout, keys, clicks, drag, wheel, pinch, moved) = (
        lens.clone(),
        lens.clone(),
        lens.clone(),
        lens.clone(),
        lens.clone(),
        lens.clone(),
        lens,
    );
    root.on_layout_tx(move |s: &mut S, r, tx| {
        // Converge with the window before measuring: a real fullscreen
        // transition resizes the window, so layout observes it even when no
        // input arrives.
        let mut fx = layout(s).poll_window_transition(tx);
        fx.extend(layout(s).dispatch(
            tx.clock(),
            ViewerEvent::Resized {
                viewport: Viewport::new(r[2], r[3]),
            },
        ));
        layout(s).queue_host(&fx, tx);
        if !fx.iter().any(|e| matches!(e, ViewerEffect::Rebuild)) {
            tx.live_only();
        }
    })
    .on_key_preview(move |s: &mut S, ev, tx| keys(s).key(ev, tx))
    .on_press_tx(move |s: &mut S, tx| {
        if let Some(p) = tx.press_point() {
            clicks(s).click([p.x, p.y], tx.touch_tap(), tx);
        } else {
            tx.live_only();
        }
    })
    .on_double_press_tx(move |s: &mut S, tx| {
        // Double press zooms only on an image hit; on the background it is a
        // no-op (the two ordinary presses already toggled controls exactly
        // twice, so a third toggle would end hidden). The coarse touch gate
        // stays: a mouse double-click toggles twice and stops there.
        if touch
            && let Some(p) = tx.press_point()
            && double(s).image_contains([p.x, p.y])
        {
            double(s).click([p.x, p.y], false, tx);
        } else {
            tx.live_only();
        }
    })
    .on_drag(move |s: &mut S, d, tx| {
        let events = pointer_step(&mut drag(s).pointer, drag_event(d));
        if events.is_empty() {
            tx.live_only();
        }
        for PointerEffect::Pan { dx, dy } in events {
            drag(s).input(ViewerEvent::PanBy { dx, dy }, tx);
        }
    })
    .on_wheel(move |s: &mut S, e, tx| {
        if e.touch {
            wheel(s).input(ViewerEvent::PanBy { dx: e.dx, dy: e.dy }, tx);
        } else {
            // PhotoSwipe 5.4.4 src/js/scroll-wheel.js:40-47; Rune dy is content-directed points.
            zoom_at(wheel(s), 2.0_f32.powf(e.dy * 0.002), [e.x, e.y], tx);
        }
        true
    })
    .on_magnify(move |s: &mut S, e, tx| {
        zoom_at(pinch(s), 1.0 + e.delta, [e.x, e.y], tx);
        true
    })
    .on_pointer_move_local(move |s: &mut S, _, tx| {
        let fx = moved(s).dispatch(tx.clock(), ViewerEvent::PointerMoved);
        // A reveal re-arms the fullscreen auto-hide: the host must receive that `WakeAt`.
        moved(s).queue_host(&fx, tx);
        if !fx.iter().any(|e| matches!(e, ViewerEffect::Rebuild)) {
            tx.live_only();
        }
    })
}

fn zoom_at(v: &mut ViewerView, factor: f32, at: [f32; 2], tx: &mut Tx) {
    if let ViewerState::Open(open) = &v.state {
        v.input(
            ViewerEvent::ZoomBy {
                factor,
                focal_x: at[0] - open.viewport.width * 0.5,
                focal_y: at[1] - open.viewport.height * 0.5,
            },
            tx,
        );
    }
}

#[cfg(test)]
#[path = "view_tests.rs"]
mod view_tests;
