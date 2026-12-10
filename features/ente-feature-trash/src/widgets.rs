//! Shared Trash/Archive screen widgets: quiet header buttons, the MiniDialog-shaped
//! confirmation panel, the restore destination list, and the loading/empty bodies.
//!
//! Official copy at rev `82415edd` is cited at each site; dialog shape follows
//! `MiniDialog.tsx:184-210` (440 pt centered panel) with the warning icon and critical continue
//! for destructive confirms (`CollectionHeader.tsx:354-364`, `SelectedFileOptions.tsx:136-144`).

#![forbid(unsafe_code)]

use std::collections::{HashMap, HashSet, VecDeque};

use ente_ui::icons;
use ente_ui::tokens::{Palette, radius, space, type_};
use rune::{Color, El, Pixels, ScrollSpec, Tx, col, el, icon, row, text};

use crate::machine::{ConfirmKind, FileOpsEvent, FileOpsState, SelectionFile};
use crate::view::{Destination, PageView, Screen};

/// `selected_count` / `selected_and_yours_count` (`translation.json:223-224`).
pub(crate) fn selection_count(selection: &[SelectionFile], user_id: i64) -> String {
    let owned = selection.iter().filter(|f| f.owner_id == user_id).count();
    if owned == selection.len() {
        format!("{} selected", selection.len())
    } else {
        format!("{} selected ({owned} yours)", selection.len())
    }
}

/// Decoded-byte admission bound for screen thumbnails: the shared active pixel budget
/// (PLAN D6, [`ente_media::ACTIVE_BYTES`]). The gallery cache is a feature-local
/// working set this feature must not depend on, so the screen enforces the same budget here.
/// Each entry costs `width × height × 4` decoded bytes (`Pixels::size`).
pub(crate) const THUMB_MAX_BYTES: usize = ente_media::ACTIVE_BYTES;

/// Entry admission bound beside [`THUMB_MAX_BYTES`]: at most this many tiles stay decoded,
/// however small each decode is.
pub(crate) const THUMB_MAX_ENTRIES: usize = 512;

/// Screen-local decoded thumbnails. Every insertion is admitted against both caps and the
/// oldest admissions are evicted first, so paging through a long list never retains every
/// decoded frame it passed. Visible tiles keep full-quality pixels; eviction only drops
/// handles, and the host re-binds a tile when it mounts again. [`ThumbCache::prune`] removes
/// ids that left the loaded list outright.
#[derive(Default)]
pub(crate) struct ThumbCache {
    entries: HashMap<i64, (Pixels, usize)>,
    order: VecDeque<i64>,
    bytes: usize,
}

impl ThumbCache {
    /// Admits one decoded thumbnail, evicting oldest-first until both caps hold. A single
    /// decode larger than the byte budget is never retained.
    pub(crate) fn insert(&mut self, id: i64, pixels: Pixels) {
        let (width, height) = pixels.size();
        let bytes = (width as usize).saturating_mul(height as usize).saturating_mul(4);
        if bytes > THUMB_MAX_BYTES {
            return;
        }
        if let Some((_, replaced)) = self.entries.remove(&id) {
            self.bytes -= replaced;
            self.order.retain(|&queued| queued != id);
        }
        self.entries.insert(id, (pixels, bytes));
        self.order.push_back(id);
        self.bytes += bytes;
        while self.entries.len() > THUMB_MAX_ENTRIES || self.bytes > THUMB_MAX_BYTES {
            let Some(oldest) = self.order.pop_front() else { break };
            if let Some((_, evicted)) = self.entries.remove(&oldest) {
                self.bytes -= evicted;
            }
        }
    }

    pub(crate) fn get(&self, id: i64) -> Option<&Pixels> {
        self.entries.get(&id).map(|(pixels, _)| pixels)
    }

    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn bytes(&self) -> usize {
        self.bytes
    }

    /// Drops ids outside `live` (restore, delete, unarchive, refresh) and frees their bytes.
    pub(crate) fn prune(&mut self, live: &HashSet<i64>) {
        let mut dropped = 0usize;
        self.entries.retain(|id, (_, bytes)| {
            let keep = live.contains(id);
            if !keep {
                dropped += *bytes;
            }
            keep
        });
        self.bytes -= dropped;
        self.order.retain(|id| self.entries.contains_key(id));
    }
}

/// One selection-bar action: the official label plus the [`FileOpsEvent`] constructor.
pub(crate) struct ScreenAction {
    pub key: &'static str,
    pub label: &'static str,
    pub danger: bool,
    pub make: fn(Vec<SelectionFile>, i64) -> FileOpsEvent,
}

pub(crate) fn trash_actions() -> [ScreenAction; 2] {
    [
        ScreenAction {
            key: "restore",
            label: "Restore",
            danger: false,
            make: |files, user_id| FileOpsEvent::RestoreRequested { files, user_id },
        },
        ScreenAction {
            key: "delete",
            label: "Delete permanently",
            danger: true,
            make: |files, user_id| FileOpsEvent::DeletePermanentlyRequested { files, user_id },
        },
    ]
}

pub(crate) fn archive_actions() -> [ScreenAction; 1] {
    [ScreenAction {
        key: "unarchive",
        label: "Unarchive",
        danger: false,
        make: |files, user_id| FileOpsEvent::UnarchiveFilesRequested { files, user_id },
    }]
}

/// A quiet header button with the official action label. Destructive actions draw the label in
/// the danger colour, mirroring the destructive icon buttons
/// (`SelectedFileOptions.tsx:331-333`).
pub(crate) fn action_button<S: 'static>(
    key: String,
    label: &str,
    danger: bool,
    disabled: bool,
    p: Palette,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    let mut button = el()
        .key(key)
        .role("button")
        .label(label)
        .focusable(!disabled)
        .disabled(disabled)
        .px(16.0)
        .py(8.0)
        .radius(radius::BUTTON)
        .fill(p.fill_faint)
        .focus_ring(1.0, 2.0, p.accent)
        .child(
            text(label)
                .font(type_::SMALL)
                .color(if danger { p.danger } else { p.text }),
        );
    if !disabled {
        button = button
            .hover_fill(p.fill_faint_hover)
            .press_on_return()
            .on_press(on_press);
    }
    button
}

/// The dialog's continue button: 104×44, radius 20, danger or accent fill with a light label
/// (the sign-out dialog's danger button in `sign_out_screen.rs:179-206`).
fn continue_button<S: 'static>(
    key: String,
    focus_key: String,
    label: &str,
    danger: bool,
    p: Palette,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    el().key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .press_on_return()
        .min_w(104.0)
        .h(44.0)
        .px(20.0)
        .radius(20.0)
        .center()
        .fill(if danger { p.danger } else { p.accent })
        .focus_ring(1.0, 2.0, p.accent)
        .child(
            text(label)
                .font(type_::BODY)
                .color(if danger { Color::WHITE } else { p.on_accent }),
        )
        .on_press(on_press)
        .on_mount(move |_: &mut S, tx: &mut Tx| {
            tx.focus(focus_key.clone(), true);
        })
}

/// The centered MiniDialog-shaped panel over a dimmed backdrop: Esc and outside click dismiss
/// through the same event as the dismiss button, so focus returns through one commit path.
#[expect(clippy::too_many_arguments)] // reason: one dialog builder's plain button/label/event props; a struct would obscure the layout
fn panel<S: 'static, E: Clone + 'static>(
    prefix: &str,
    key: &str,
    title: &str,
    message: &str,
    dismiss_label: &str,
    dismiss_event: E,
    confirm_key: String,
    confirm_label: &str,
    confirm_event: E,
    danger: bool,
    p: &Palette,
    push: impl Fn(&mut S, E) + Clone + 'static,
) -> El {
    let push_modal = push.clone();
    let push_dismiss = push.clone();
    let dismiss_for_modal = dismiss_event.clone();
    el().key(format!("{prefix}-{key}"))
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(Color::BLACK.alpha(0.5))
        .backdrop_blur(30.0)
        .center()
        .child(
            col()
                .key(format!("{prefix}-{key}-panel"))
                .role("dialog")
                .label(title.to_owned())
                .modal_tx(true, move |s: &mut S, _: &mut Tx| {
                    push_modal(s, dismiss_for_modal.clone());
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
                        .child(action_button(
                            format!("{prefix}-{key}-cancel"),
                            dismiss_label,
                            false,
                            false,
                            *p,
                            move |s: &mut S| push_dismiss(s, dismiss_event.clone()),
                        ))
                        .child(continue_button(
                            format!("{prefix}-{key}-confirm"),
                            confirm_key,
                            confirm_label,
                            danger,
                            *p,
                            move |s: &mut S| push(s, confirm_event.clone()),
                        )),
                ),
        )
}

/// The file-ops dialogs over both screens: confirmations, the restore destination selector and
/// the failure dialog. Rendered last so they paint above the grid; the pinned layer leaves the
/// scroll offset untouched.
pub(crate) fn ops_dialog<S: 'static, V: crate::view::PageView>(
    ops: &FileOpsState,
    destinations: &[Destination],
    p: &Palette,
    lens_mut: fn(&mut S) -> &mut Screen<V>,
) -> Option<El> {
    let push = move |s: &mut S, event: FileOpsEvent| lens_mut(s).push_ops(event);
    match ops {
        FileOpsState::Confirming { kind, files, .. } => {
            let count = files.len();
            let (title, message, confirm) = match kind {
                // `trash_items_title/message` (`translation.json:215-218`).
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
                // `delete_files_title/message`, continue `Delete` (`translation.json:221-222,225`).
                ConfirmKind::DeletePermanently => (
                    "Delete immediately?".to_owned(),
                    "Selected files will be permanently deleted from your Ente account.".to_owned(),
                    "Delete",
                ),
            };
            Some(panel(
                "ops",
                "confirm",
                &title,
                &message,
                "Cancel",
                FileOpsEvent::ConfirmDismissed,
                "ops-confirm-confirm".to_owned(),
                confirm,
                FileOpsEvent::ConfirmAccepted,
                true,
                p,
                push,
            ))
        }
        FileOpsState::ChoosingDestination { .. } => Some(destination_dialog(destinations, p, push)),
        // Official file-op failures route to the generic error (`onGenericError` catch in
        // `use-selected-file-operations.ts:234,292`): `generic_error` / `generic_error_retry`
        // (`translation.json:32-33`), dismiss `Cancel` (`:338`), retry `Try again` (`:1134`).
        FileOpsState::Failed { .. } => Some(panel(
            "ops",
            "failed",
            "Something went wrong",
            "Something went wrong, please try again",
            "Cancel",
            FileOpsEvent::FailureDismissed,
            "ops-failed-confirm".to_owned(),
            "Try again",
            FileOpsEvent::RetryRequested,
            false,
            p,
            push,
        )),
        FileOpsState::Idle { .. } | FileOpsState::Pending { .. } => None,
    }
}

/// The restore album selector: `ChoosingDestination` opens it with no dialog
/// (`SelectedFileOptions.tsx:129-133`), titled `Restore to album` (`translation.json:667`).
fn destination_dialog<S: 'static>(
    destinations: &[Destination],
    p: &Palette,
    push: impl Fn(&mut S, FileOpsEvent) + Clone + 'static,
) -> El {
    let push_modal = push.clone();
    let push_cancel = push.clone();
    let mut list = col().key("ops-destinations-list").w_full().gap(8.0);
    for destination in destinations {
        let id = destination.id;
        let push_dest = push.clone();
        list = list.child(action_button(
            format!("ops-dest-{id}"),
            &destination.name,
            false,
            false,
            *p,
            move |s: &mut S| push_dest(s, FileOpsEvent::DestinationChosen { collection: id }),
        ));
    }
    // The list scrolls inside a bounded box so every album stays reachable no matter how
    // many the account holds; Cancel stays pinned below it.
    let list = list.max_h(360.0).scroll(ScrollSpec { stick_bottom: false });
    el().key("ops-destinations")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(Color::BLACK.alpha(0.5))
        .backdrop_blur(30.0)
        .center()
        .child(
            col()
                .key("ops-destinations-panel")
                .role("dialog")
                .label("Restore to album")
                .modal_tx(true, move |s: &mut S, _: &mut Tx| {
                    push_modal(s, FileOpsEvent::DestinationCancelled);
                })
                .w_full()
                .max_w(440.0)
                .gap(16.0)
                .padding(24.0)
                .radius(radius::DIALOG)
                .fill(p.paper2)
                .child(text("Restore to album").font(type_::H6).color(p.text))
                .child(list)
                .child(row().gap(12.0).justify_end().child(action_button(
                    "ops-dest-cancel".to_owned(),
                    "Cancel",
                    false,
                    false,
                    *p,
                    move |s: &mut S| push_cancel(s, FileOpsEvent::DestinationCancelled),
                ))),
        )
}

/// The Empty trash confirmation: `Empty trash?` / `These files will be permanently deleted
/// from your Ente account.` / `Empty trash` (`CollectionHeader.tsx:354-364`,
/// `translation.json:692-694`).
pub(crate) fn empty_confirm_dialog<S: 'static, V: PageView>(
    prefix: &'static str,
    p: &Palette,
    confirmed: V::Event,
    dismissed: V::Event,
    lens_mut: fn(&mut S) -> &mut Screen<V>,
) -> El {
    panel(
        prefix,
        "empty-confirm",
        "Empty trash?",
        "These files will be permanently deleted from your Ente account.",
        "Cancel",
        dismissed,
        format!("{prefix}-empty-confirm-confirm"),
        "Empty trash",
        confirmed,
        true,
        p,
        move |s: &mut S, event: V::Event| lens_mut(s).push_view(event),
    )
}

/// The Empty trash header button. It shows only when the view offers `empty_event` (trash with
/// a positive file count) and stays inert while busy, like the official quick option
/// (`CollectionHeader.tsx:784,935-936`).
pub(crate) fn empty_button<S: 'static, V: PageView>(
    prefix: &'static str,
    busy: bool,
    p: Palette,
    lens_mut: fn(&mut S) -> &mut Screen<V>,
) -> El {
    action_button(
        format!("{prefix}-empty"),
        "Empty trash",
        true,
        busy,
        p,
        move |s: &mut S| {
            if let Some(event) = lens_mut(s).view.empty_event() {
                lens_mut(s).push_view(event);
            }
        },
    )
}

/// Loading skeleton: the title header stays mounted while the first page loads, with faint
/// tiles where the grid will be.
pub(crate) fn skeleton_grid(prefix: &str, columns: usize, tile: f32, p: &Palette) -> El {
    let mut body = col()
        .key(format!("{prefix}-loading"))
        .w_full()
        .px(space::GRID_PADDING)
        .gap(4.0);
    for r in 0..3 {
        let mut lane = row().w_full().h(tile + 4.0).gap(4.0).items_start();
        for c in 0..columns {
            lane = lane.child(
                el().key(format!("{prefix}-skel-{r}-{c}"))
                    .size(tile, tile)
                    .radius(radius::TILE)
                    .fill(p.fill_faint),
            );
        }
        body = body.child(lane);
    }
    body
}

/// The duck empty state (`AlbumEmptyState.tsx:9-119`): backdrop and duck at the official
/// offsets over a 265.2×215.2 box, under the `Nothing to see here` title
/// (`translation.json:70`). Trash and archive never offer add-photos here.
pub(crate) fn empty_state(prefix: &str, p: &Palette) -> El {
    col()
        .key(format!("{prefix}-empty-state"))
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .center()
        .gap(24.0)
        .child(
            el().size(265.2, 215.2)
                .a11y_hidden()
                .child(
                    icon(&icons::DUCK_BACKDROP, 276.0)
                        .size(276.0, 204.6)
                        .pin(Some(-5.4), Some(10.8), None, None),
                )
                .child(
                    icon(&icons::DUCK, 215.8)
                        .size(215.8, 187.5)
                        .pin(Some(21.5), Some(23.2), None, None),
                ),
        )
        .child(text("Nothing to see here").font(type_::EMPTY_TITLE).color(p.text))
}
