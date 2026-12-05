//! Fixture-bindable viewer. No engine, decoder or timer runs here; dispatch returns effects.
use std::rc::Rc;
use std::sync::Arc;

use ente_ui::tokens::{Palette, type_};
use rune::{El, Icon, KeyEvent, Pixels, Tx, el, icon, row, text};

use crate::input::{PointerEffect, PointerState, drag_event, key_input, pointer_step};
use crate::{
    FileKind, KeyAction, OpenViewer, SlotState, ViewerEffect, ViewerEvent, ViewerProgress, ViewerState, Viewport,
    ZoomState,
};

/// OS fullscreen follow-up: explicit sync machine (no encoded state — one
/// enum, total step below). The window is the source of truth; the machine
/// never assumes a request. A `Requested` state was deliberately left out: a
/// denied request has no verdict signal at this Rune rev, so suppressing the
/// follow-up while "in flight" would leave refused chrome stale indefinitely.
/// Level-triggered reconcile converges both confirmation and refusal; the
/// same-turn flicker it permits is bounded by the frame rate and self-corrects.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum WindowFullscreenSync {
    /// No OS report seen yet; nothing to reconcile against.
    #[default]
    Unseen,
    /// A fixture scene declares fullscreen chrome without a window behind it.
    /// OS reports never dislodge it; only real confirmation syncs it.
    Assumed,
    /// Last OS-reported window state. The poll below follows it whenever the
    /// machine disagrees — including open-into-fullscreen and a refused
    /// request, which edge-triggered designs miss.
    Synced(bool),
}

/// Inputs to the window-fullscreen sync machine. `Observed` arrives from the
/// view on every build (`Cx::is_full_screen`); `Reconcile` arrives from
/// `input`/layout with what the machine currently shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SyncEvent {
    Observed(bool),
    Reconcile { showing: bool },
}

/// Total transition table: every state × event pair is named, no wildcards.
/// The follow-up (`Some`) tells the caller to dispatch
/// `WindowFullscreenChanged`; the machine itself reconciles (no-op if it
/// already matches), so converging never churns.
fn step_sync(state: WindowFullscreenSync, event: SyncEvent) -> (WindowFullscreenSync, Option<bool>) {
    match (state, event) {
        // First sighting baselines; the poll below converges the machine
        // (open-into-fullscreen flips here, the usual case reconciles silent).
        (WindowFullscreenSync::Unseen, SyncEvent::Observed(have)) => (WindowFullscreenSync::Synced(have), None),
        (WindowFullscreenSync::Unseen, SyncEvent::Reconcile { .. }) => (WindowFullscreenSync::Unseen, None),
        // Fixture fiction holds until the OS actually confirms it.
        (WindowFullscreenSync::Assumed, SyncEvent::Observed(true)) => (WindowFullscreenSync::Synced(true), None),
        (WindowFullscreenSync::Assumed, SyncEvent::Observed(false)) => (WindowFullscreenSync::Assumed, None),
        (WindowFullscreenSync::Assumed, SyncEvent::Reconcile { .. }) => (WindowFullscreenSync::Assumed, None),
        // Steady state tracks the OS; the poll follows real divergences.
        (WindowFullscreenSync::Synced(_), SyncEvent::Observed(have)) => (WindowFullscreenSync::Synced(have), None),
        (WindowFullscreenSync::Synced(have), SyncEvent::Reconcile { showing }) if showing == have => {
            (WindowFullscreenSync::Synced(have), None)
        }
        (WindowFullscreenSync::Synced(have), SyncEvent::Reconcile { .. }) => {
            (WindowFullscreenSync::Synced(have), Some(have))
        }
    }
}

#[derive(Default)]
pub struct ViewerView {
    state: ViewerState,
    painted: Vec<Pixels>,
    pointer: PointerState,
    /// The window-fullscreen sync machine above. `view` feeds it OS reports
    /// (shared ref is enough: `Cell`); `input`/layout reconcile through it.
    sync: std::cell::Cell<WindowFullscreenSync>,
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

    pub fn key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        let input = key_input(ev);
        let ViewerState::Open(open) = &self.state else {
            return false;
        };
        // PR-3b renders the Info/Shortcuts panels; until then keep them inactive so
        // I/? can never open an invisible overlay that swallows the other keys.
        let action = match crate::map_key(open.overlay, input) {
            None | Some(KeyAction::OpenInfo | KeyAction::OpenShortcuts) => return false,
            Some(action) => action,
        };
        // Official 82415ed web/packages/gallery/components/viewer/FileViewer.tsx:1219-1225:
        // Chromium consumes the first Esc to exit HTML fullscreen while the
        // viewer stays open; only a second Esc closes it. Match it: Esc in
        // fullscreen exits first (the machine toggles and emits SetFullscreen,
        // which `input` forwards), Esc windowed closes.
        if matches!(action, KeyAction::CloseViewer) && open.controls.is_fullscreen() {
            self.input(ViewerEvent::ToggleFullscreen, tx);
            return true;
        }
        self.input(ViewerEvent::KeyPressed(input), tx);
        true
    }

    /// Rune owns focus; its Tx queues focus after the current control activation.
    /// The host receives I/O effects separately through dispatch (PR-2 integration).
    fn input(&mut self, event: ViewerEvent, tx: &mut Tx) {
        // Converge with the window before acting: a divergence between the
        // machine and the last OS report becomes the machine state first.
        let mut effects = self.poll_window_transition(tx);
        effects.extend(self.dispatch(tx.clock(), event));
        // The window owns fullscreen: forward the machine's request. The next
        // poll reconciles back if the OS never confirms (see `step_sync`).
        if let Some(fullscreen) = fullscreen_request(&effects) {
            tx.set_full_screen(fullscreen);
        }
        if !effects.iter().any(|e| matches!(e, ViewerEffect::Rebuild)) {
            tx.live_only();
        }
        // Scenes deliberately do not execute fetch/decode/timer/fullscreen effects.
        // PR-3b supplies overlay focus; until then keyboard ownership stays here.
        tx.focus(
            if self.state.is_open() {
                "viewer"
            } else {
                "viewer-closed"
            },
            false,
        );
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

type Lens<S> = Rc<dyn for<'a> Fn(&'a mut S) -> &'a mut ViewerView>;

/// Entire viewer root is measured by Rune. No estimated layout coordinates enter input.
pub fn view<S: 'static>(
    v: &ViewerView,
    lens: impl for<'a> Fn(&'a mut S) -> &'a mut ViewerView + 'static,
    touch: bool,
    window_fullscreen: bool,
) -> El {
    // The OS owns fullscreen: feed its reported state into the sync machine.
    // Fixture scenes declare `Assumed` instead, so their chrome stays stable
    // without a window behind them.
    v.note_window_fullscreen(window_fullscreen);
    let lens: Lens<S> = Rc::new(lens);
    let p = ente_ui::tokens::viewer_palette(); // Official island colour-scheme: dark in both themes (photoswipe.css:803-828).
    let ViewerState::Open(open) = &v.state else {
        return el()
            .key("viewer-closed")
            .w_full()
            .h_full()
            .focusable(true)
            .fill(p.shell);
    };
    let (w, h) = (open.viewport.width, open.viewport.height);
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
    } else if let Some(thumb) = &open.current_item().thumb {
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
    let status = if open.current_item().kind != FileKind::Image {
        // translation.json:1046 (unpreviewable_file_message): the upload-flow
        // "File type not supported" (:137) is the wrong source for a viewer
        // slide; PLAN D8 stills scope shows videos/live photos as unpreviewable.
        Some(("This file could not be previewed".to_owned(), None, false))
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
        // (uiElementsData order 6), ahead of fullscreen/close.
        let bar_pad = if narrow { 0.0 } else { 12.0 };
        let bar_x = bar_inset + bar_pad;
        let bar_y = bar_inset + 1.0;
        let (pad_l, pad_r, nudge) = if narrow { (16.0, 8.0, 3.0) } else { (28.0, 16.0, 6.0) };
        let mut bar = row()
            .key("viewer-toolbar")
            .absolute(bar_x + pad_l, bar_y + 16.0)
            .size(((w - bar_x - pad_r + nudge) - (bar_x + pad_l)).max(0.0), 44.0)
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
        // spacer that pushes fullscreen/close to the trailing edge. Hidden
        // while an over-limit Ready slide shows only the placeholder.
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
            .child(button(
                "viewer-fullscreen",
                if open.controls.is_fullscreen() {
                    "Exit fullscreen"
                } else {
                    "Fullscreen"
                },
                Some(if open.controls.is_fullscreen() {
                    &FULLSCREEN_EXIT
                } else {
                    &FULLSCREEN
                }),
                || ViewerEvent::ToggleFullscreen,
                lens.clone(),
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
    bind(root, lens, touch)
}

fn button<S: 'static>(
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

// Official 82415ed web/packages/gallery/components/viewer/icons.tsx:4-9,33-38;
// PhotoSwipe 5.4.4 default close/zoom paths; Hugeicons ArrowLeft01/ArrowRight01.
const fn glyph(name: &'static str, body: &'static str) -> Icon {
    Icon { name, view: 24.0, body }
}
// PhotoSwipe default icons have a 32-unit viewBox.
static CLOSE: Icon = Icon {
    name: "viewer-close",
    view: 32.0,
    body: r#"<path d="M24 10l-2-2-6 6-6-6-2 2 6 6-6 6 2 2 6-6 6 6 2-2-6-6z" fill="currentColor"/>"#,
};
static ZOOM: Icon = Icon {
    name: "viewer-zoom",
    view: 32.0,
    body: r##"<path d="M17.426 19.926a6 6 0 1 1 1.5-1.5L23 22.5 21.5 24l-4.074-4.074z" fill="currentColor"/><path d="M11 16v-2h6v2zM13 12h2v6h-2z" fill="#2b2b2b"/>"##,
};
static ZOOM_OUT: Icon = Icon {
    name: "viewer-zoom-out",
    view: 32.0,
    body: r##"<path d="M17.426 19.926a6 6 0 1 1 1.5-1.5L23 22.5 21.5 24l-4.074-4.074z" fill="currentColor"/><path d="M11 16v-2h6v2z" fill="#2b2b2b"/>"##,
};
static PREV: Icon = glyph(
    "viewer-prev",
    r#"<path d="M15 6C15 6 9.00001 10.4189 9 12C8.99999 13.5812 15 18 15 18" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
);
static NEXT: Icon = glyph(
    "viewer-next",
    r#"<path d="M9 6C9 6 15 10.4189 15 12C15 13.5812 9 18 9 18" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
);
static FULLSCREEN: Icon = glyph(
    "viewer-fullscreen",
    r#"<path d="M7 14H5v5h5v-2H7zm-2-4h2V7h3V5H5zm12 7h-3v2h5v-5h-2zM14 5v2h3v3h2V5z" fill="currentColor"/>"#,
);
static FULLSCREEN_EXIT: Icon = glyph(
    "viewer-fullscreen-exit",
    r#"<path d="M5 16h3v3h2v-5H5zm3-8H5v2h5V5H8zm6 11h2v-3h3v-2h-5zm2-11V5h-2v5h5V8z" fill="currentColor"/>"#,
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_and_replacement_release_painted_pixel_owners() {
        for replace in [false, true] {
            let mut v = crate::fixture::scene("viewer-ready-fit");
            assert_eq!(v.painted.len(), 1);
            let weak = Arc::downgrade(&v.painted[0].source);
            let event = if replace {
                ViewerEvent::Open {
                    source: crate::Source::Engine,
                    items: vec![],
                    index: 0,
                    viewport: Viewport::new(1170.0, 710.0),
                    fullscreen: false,
                }
            } else {
                ViewerEvent::Close
            };
            v.dispatch(0.0, event);
            assert!(v.painted.is_empty());
            assert!(weak.upgrade().is_none(), "a retired pixel source is still retained");
        }
        let mut v = crate::fixture::scene("viewer-ready-fit");
        let previous_tree_handle = v.painted[0].clone();
        v.dispatch(0.0, ViewerEvent::Close);
        assert_eq!(
            previous_tree_handle.size(),
            (0, 0),
            "retired bytes must not wait for Rune's next commit"
        );
        let mut v = crate::fixture::scene("viewer-ready-fit");
        let weak = Arc::downgrade(&v.painted[0].source);
        v.dispatch(
            0.0,
            ViewerEvent::TimelineUpdated {
                items: vec![crate::ViewerItem {
                    id: 42,
                    title: "Replacement".into(),
                    creation_time: 0,
                    kind: crate::FileKind::Image,
                    width: Some(1600),
                    height: Some(1000),
                    size_bytes: None,
                    thumb: None,
                }],
                clear_failed: false,
            },
        );
        assert!(v.state.is_open());
        assert!(v.painted.is_empty());
        assert!(weak.upgrade().is_none(), "timeline retirement kept pixels");
    }
}

#[cfg(test)]
mod sync_tests {
    use super::*;

    fn step(state: WindowFullscreenSync, event: SyncEvent) -> (WindowFullscreenSync, Option<bool>) {
        step_sync(state, event)
    }

    #[test]
    fn unseen_first_sighting_baselines() {
        // The first sighting only records; the poll converges the machine
        // (open-into-fullscreen flips there, the usual case is a no-op).
        assert_eq!(
            step(WindowFullscreenSync::Unseen, SyncEvent::Observed(true)),
            (WindowFullscreenSync::Synced(true), None)
        );
        assert_eq!(
            step(WindowFullscreenSync::Unseen, SyncEvent::Observed(false)),
            (WindowFullscreenSync::Synced(false), None)
        );
        assert_eq!(
            step(WindowFullscreenSync::Unseen, SyncEvent::Reconcile { showing: false }),
            (WindowFullscreenSync::Unseen, None)
        );
    }

    #[test]
    fn steady_state_tracks_the_os_and_follows_divergence() {
        assert_eq!(
            step(WindowFullscreenSync::Synced(false), SyncEvent::Observed(false)),
            (WindowFullscreenSync::Synced(false), None)
        );
        // Refused (or lapsed) requests converge: the machine reverts on the
        // next reconcile instead of holding stale chrome.
        assert_eq!(
            step(
                WindowFullscreenSync::Synced(false),
                SyncEvent::Reconcile { showing: true }
            ),
            (WindowFullscreenSync::Synced(false), Some(false))
        );
        assert_eq!(
            step(WindowFullscreenSync::Synced(true), SyncEvent::Observed(false)),
            (WindowFullscreenSync::Synced(false), None)
        );
        assert_eq!(
            step(
                WindowFullscreenSync::Synced(true),
                SyncEvent::Reconcile { showing: true }
            ),
            (WindowFullscreenSync::Synced(true), None)
        );
    }

    #[test]
    fn fixture_assumption_holds_until_confirmed() {
        // No window stands behind fixture chrome: unconfirmed reports never
        // dislodge it, so interactive fixture tests stay stable.
        assert_eq!(
            step(WindowFullscreenSync::Assumed, SyncEvent::Observed(false)),
            (WindowFullscreenSync::Assumed, None)
        );
        assert_eq!(
            step(WindowFullscreenSync::Assumed, SyncEvent::Reconcile { showing: true }),
            (WindowFullscreenSync::Assumed, None)
        );
        assert_eq!(
            step(WindowFullscreenSync::Assumed, SyncEvent::Observed(true)),
            (WindowFullscreenSync::Synced(true), None)
        );
    }
}

#[cfg(test)]
mod forward_tests {
    use super::*;

    fn set(fullscreen: bool) -> ViewerEffect {
        ViewerEffect::SetFullscreen(fullscreen)
    }

    #[test]
    fn fullscreen_request_takes_the_last_window_word() {
        assert_eq!(fullscreen_request(&[]), None);
        assert_eq!(fullscreen_request(&[set(true)]), Some(true));
        assert_eq!(
            fullscreen_request(&[set(true), ViewerEffect::Rebuild, set(false)]),
            Some(false)
        );
        assert_eq!(fullscreen_request(&[ViewerEffect::Rebuild]), None);
    }
}

#[cfg(test)]
mod zoom_gate_tests {
    use super::*;
    use crate::slots::SlotState;

    /// M11: removing the over-limit conjunct must fail this test. The
    /// call-site deletion (always show the button) is headless-unobservable:
    /// no public path constructs an over-limit Ready slide, so only the
    /// predicate itself is pinned here.
    #[test]
    fn zoom_button_hides_on_unpaintable_slides() {
        let mut v = crate::fixture::scene("viewer-ready-fit");
        let ViewerState::Open(ref mut open) = v.state else {
            panic!("fixture must open");
        };
        // Paintable and zoomable: the button shows.
        assert!(zoom_button_visible(open, 8192));
        // Same slide past the texture limit: the view shows only the
        // thumbnail placeholder, so the button hides.
        let id = open.current_item().id;
        let Some(slot) = open.slots.iter_mut().find(|s| s.file_id == id) else {
            panic!("no slot for the current file");
        };
        slot.state = SlotState::Ready {
            width: 9000,
            height: 100,
            bytes: 9000 * 100 * 4,
            exif: None,
        };
        assert!(!zoom_button_visible(&*open, 8192));
        // At exactly the limit the slide is paintable again.
        let Some(slot) = open.slots.iter_mut().find(|s| s.file_id == id) else {
            panic!("no slot for the current file");
        };
        slot.state = SlotState::Ready {
            width: 8192,
            height: 100,
            bytes: 8192 * 100 * 4,
            exif: None,
        };
        assert!(zoom_button_visible(&*open, 8192));
    }

    #[test]
    fn dims_over_limit_checks_both_axes() {
        assert!(!dims_over_limit(Some((8192, 100)), 8192));
        assert!(!dims_over_limit(Some((100, 8192)), 8192));
        assert!(dims_over_limit(Some((8193, 100)), 8192));
        assert!(dims_over_limit(Some((100, 8193)), 8192));
        assert!(!dims_over_limit(None, 8192));
    }
}
