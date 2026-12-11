//! The timeline inside the content card: a bounded scroll viewport around `virtual_rows`, so only
//! mounted rows are built, and tiles bound to their pixel handles once.
//!
//! Row anatomy follows web/apps/photos/src/components/FileList.tsx `FileListRow`: inline padding,
//! 4 pt column gap, date groups joined by a 44 pt column, date headers 48 pt high in muted text.
//! Empty Home: ente 82415ed, web/apps/photos/src/components/gallery/sections/albums/
//! GalleryEmptyState.tsx:43-164,248-258; GalleryLoadingSkeleton.tsx:10-83.
//! Strings: web/packages/base/locales/en-US/translation.json:53,117-118,211.

use std::borrow::Cow;

use ente_ui::icons;
use ente_ui::tokens::{Palette, Width, radius, space, type_};
use rune::{Color, El, GrowthSpec, Icon, Key, KeyEvent, ScrollSpec, Shadow, Tx, col, el, icon, row, text};

use crate::dates::{grouped, memories};
use crate::layout::{GAP, GROUP_SPACER, Row};
use crate::machine::{GalleryEvent, LayoutState};
use crate::scrubber::Overlays;
use crate::scrubber_view;
use crate::selection::{DaySelection, SelectionActions, SelectionEvent};
use crate::{FileKind, Gallery, Item, Screen};

/// The scroll viewport's key; its width drives the grid.
pub const VIEWPORT: &str = "gallery-viewport";

/// The gallery for app state `S`, reached through `lens` (handlers get `&mut S`). The width
/// class independently controls responsive spacing and type, regardless of enabled overlays.
/// `actions` projects the shell's file-ops machine: `Pending` disables the bar's mutations.
pub fn view<S: 'static>(
    g: &Gallery,
    p: &Palette,
    lens: fn(&S) -> &Gallery,
    lens_mut: fn(&mut S) -> &mut Gallery,
    overlays: Overlays,
    actions: SelectionActions,
    width: Width,
) -> El {
    match g.screen() {
        // One outer column for both states: a degraded-sync banner appearing mid-drag must
        // insert a sibling above the grid, not replace the root and remount the list (which
        // drops the held drag and resets the scroll offset; #67).
        Screen::Grid => {
            let mut root = col()
                .grow(1.0)
                .min_h(0.0)
                .w_full()
                .on_key_preview(selection_preview(lens_mut));
            if g.model.selection.is_selecting() {
                root = root.child(selection_bar(g, p, actions, lens_mut));
            }
            root.child(grid(g, p, lens, lens_mut, overlays))
        }
        Screen::Degraded(why) => {
            let mut root = col()
                .grow(1.0)
                .min_h(0.0)
                .w_full()
                .on_key_preview(selection_preview(lens_mut))
                .child(sync_warning(p, &why, lens_mut));
            if g.model.selection.is_selecting() {
                root = root.child(selection_bar(g, p, actions, lens_mut));
            }
            root.child(grid(g, p, lens, lens_mut, overlays))
        }
        // Signed-out placeholder until login UI lands (docs/parity/ledger.md).
        Screen::Empty => welcome(p, width),
        Screen::SignedOut => message(p, "Sign in to see your photos"),
        Screen::Starting => loading_screen(p),
        // Web's FeedSection (web/apps/photos/src/components/gallery/sections/feed/FeedSection.tsx:156-171)
        // keeps the Retry control visible even when `items.length === 0`; unlike the main gallery's
        // silent 5-minute `setInterval` pull (use-gallery-library.ts:215-226), we avoid idle polling
        // timers and surface Retry directly for sync/post-sync timeline errors with empty cache.
        Screen::Failed {
            message: why,
            retryable,
        } => failed_screen(p, &why, retryable, lens_mut),
    }
}

/// Selection shortcuts preview (`use-selection-shortcuts.ts:62-68`): Escape
/// clears, Ctrl/Cmd+A selects all. Mounted on the gallery root so it also
/// fires while focus is on the selection bar (a sibling of the grid);
/// preview runs before focus navigation, and a modal above the gallery
/// (viewer, dialogs) blocks it.
fn selection_preview<S: 'static>(
    lens_mut: fn(&mut S) -> &mut Gallery,
) -> impl Fn(&mut S, &KeyEvent, &mut Tx) -> bool + 'static {
    move |s: &mut S, ev: &KeyEvent, _tx| {
        let gallery = lens_mut(s);
        if ev.key == Key::Escape && gallery.model.selection.is_selecting() {
            gallery.selection_event(SelectionEvent::ClearRequested);
            true
        } else if ev.is_command('a') {
            gallery.selection_event(SelectionEvent::SelectAll);
            true
        } else {
            false
        }
    }
}

fn retry_button<S: 'static>(p: &Palette, lens_mut: fn(&mut S) -> &mut Gallery) -> El {
    el().key("gallery-sync-retry")
        .role("button")
        .label("Retry sync")
        .focusable(true)
        .px(10.0)
        .py(4.0)
        .radius(radius::TILE)
        .fill(p.fill_faint)
        .hover_fill(p.fill_faint_hover)
        .on_press(move |s: &mut S| {
            lens_mut(s).handle(GalleryEvent::RetrySync, None);
        })
        .child(text("Retry").font(type_::MINI).color(p.text))
}

/// Unobtrusive status banner above the cached timeline when sync fails, keeping cached items
/// visible with a Retry action (web/apps/photos/src/components/gallery/sections/feed/FeedSection.tsx:156-171).
fn sync_warning<S: 'static>(p: &Palette, why: &str, lens_mut: fn(&mut S) -> &mut Gallery) -> El {
    row()
        .key("gallery-sync-error")
        .role("status")
        .w_full()
        .px(space::GRID_PADDING)
        .pt(8.0)
        .child(
            row()
                .w_full()
                .px(12.0)
                .py(8.0)
                .gap(12.0)
                .items_center()
                .justify_between()
                .radius(radius::BUTTON)
                .fill(p.paper2)
                .child(
                    row()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(8.0)
                        .items_center()
                        .child(el().size(6.0, 6.0).radius(3.0).fill(p.danger))
                        .child(
                            text(format!("Couldn't refresh library ({why}) — showing cached photos"))
                                .font(type_::SMALL)
                                .color(p.text_muted)
                                .truncate(),
                        ),
                )
                .child(retry_button(p, lens_mut)),
        )
}

fn message(p: &Palette, s: &str) -> El {
    col()
        .key("gallery-message")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .center()
        .child(text(s).font(type_::BODY).color(p.text_faint))
}

fn failed_screen<S: 'static>(p: &Palette, why: &str, retryable: bool, lens_mut: fn(&mut S) -> &mut Gallery) -> El {
    let base = message(p, &format!("Couldn't load your library ({why})"));
    if retryable {
        base.gap(12.0).child(retry_button(p, lens_mut))
    } else {
        base
    }
}

/// The timeline viewport with its scrubber and back-to-top overlays.
fn grid<S: 'static>(
    g: &Gallery,
    p: &Palette,
    lens: fn(&S) -> &Gallery,
    lens_mut: fn(&mut S) -> &mut Gallery,
    overlays: Overlays,
) -> El {
    let live = g.scroll.clone();
    let viewport = list(g, p, lens, lens_mut).on_scroll_offset(move |at| live.follow(at));
    col()
        .key("gallery")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .child(viewport)
        .children(scrubber_view::overlays::<S>(g, p, overlays))
}

fn list<S: 'static>(g: &Gallery, p: &Palette, lens: fn(&S) -> &Gallery, lens_mut: fn(&mut S) -> &mut Gallery) -> El {
    let viewport = col()
        .key(VIEWPORT)
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .scroll(ScrollSpec { stick_bottom: false })
        .on_layout_tx(move |s: &mut S, r: [f32; 4], tx| {
            let scale = tx.scale();
            if !lens_mut(s).handle(GalleryEvent::Resized { width: r[2], scale }, None) {
                tx.live_only();
            }
        });
    let LayoutState::Measured(layout) = &g.model.layout else {
        return viewport;
    };
    let palette = *p;
    let rows = col()
        .key("gallery-rows")
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_rows(
            layout.rows.len(),
            layout.grid.tile_row(),
            move |s: &S, i| Cow::Owned(lens(s).model.row_key(i)),
            move |s: &S, i| build_row(lens(s), &palette, i, lens_mut),
        )
        .virtual_rows_version(layout.version)
        // A third of a viewport mounted either side: enough to hide row mounting while
        // scrolling, without holding far-away tiles (their pixels count against the budget).
        .virtual_overscan(0.35, 0.2)
        .on_visible_rows(move |s: &mut S, range| {
            let gallery = lens_mut(s);
            let relabeled = gallery.scroll.set_visible(range.clone());
            let changed = gallery.handle(GalleryEvent::VisibleRows(range), None);
            // A month change on scroll rebuilds the pill's own text; positions and the
            // thumb update through lives.
            relabeled || changed
        });
    viewport.child(rows)
}

/// The loaded library is empty: the official welcome card over a dimmed skeleton.
/// GalleryEmptyState.tsx at ente 82415ed, shown when the active collection is `all` with zero
/// files and `isFirstLoad` is false (AlbumsSection.tsx:344-351). Our broader loading/error
/// policy intentionally differs (docs/parity/ledger.md). The artwork overlaps the
/// card's top (`top: -96`, 300 wide from `sm` up; `-80`, 256 wide below 600); the card is at
/// most 600 wide, 538 tall with radius 42 (`xs`: 478, 30), centred with `mt` 88 (`xs`: 72).
/// The official `translateY(-28px)` optical shift is a Rune offset. The title centres "Welcome to" with the
/// wordmark logo inline (Outfit 700, 36/28, logo 24 tall; `xs`: 28/22, logo 19), then
/// `gallery_empty_state_subtitle` (Inter 600, 20/20; `xs`: 16/18). The live "memories
/// secured" count is omitted: it needs the service's production-wide files count.
/// The duck (AlbumEmptyState.tsx) is not this screen: FileList.tsx:373-385 only shows it for
/// an empty album or file list, which this client has no UI for yet.
fn welcome(p: &Palette, width: Width) -> El {
    let narrow = width == Width::Narrow;
    let (card_h, card_r, card_pt, card_mt, art_w, art_top, title, subtitle, pad_x) = if narrow {
        (
            478.0,
            30.0,
            180.0,
            72.0,
            256.0,
            -80.0,
            type_::WELCOME_TITLE_NARROW,
            type_::WELCOME_SUBTITLE_NARROW,
            20.0,
        )
    } else {
        (
            538.0,
            42.0,
            232.0,
            88.0,
            300.0,
            -96.0,
            type_::WELCOME_TITLE,
            type_::WELCOME_SUBTITLE,
            32.0,
        )
    };
    let art_h = art_w * 305.183 / 351.0;
    let logo_h = if narrow { 19.0 } else { 24.0 };
    let logo_w = logo_h * 844.0 / 264.0;
    // Out of flow: a negative top margin would pull the content up with the wrapper, so the
    // artwork hangs from a zero-height, artwork-wide anchor box riding at the content's top.
    // Icons draw their viewBox fitted and centred, so the box is exactly the artwork's size.
    let art = row().w_full().justify_center().h(0.0).a11y_hidden().child(
        el().w(art_w).h(0.0).child(
            icon(&icons::EMPTY_STATE_ART, art_w)
                .size(art_w, art_h)
                .absolute(0.0, art_top - card_pt)
                .key("welcome-art"),
        ),
    );
    // The logo is monochrome, so it draws at the box's smaller side: a square box keeps it
    // at the official height, and the row's fixed text line-height keeps the row tight while
    // the box's invisible padding overflows.
    let heading = row()
        .w_full()
        .h(if narrow { 22.0 } else { 28.0 })
        .justify_center()
        .items_center()
        .gap(if narrow { 6.0 } else { 8.0 })
        .mt(if narrow { 6.0 } else { 8.0 })
        .child(text("Welcome to").font(title).color(p.text))
        .child(
            el().size(if narrow { 64.0 } else { 80.0 }, if narrow { 22.0 } else { 28.0 })
                .center()
                .child(
                    icon(&icons::WORDMARK, logo_w)
                        .color(p.text)
                        .offset(0.0, if narrow { 1.0 } else { 2.0 })
                        .key("welcome-wordmark"),
                ),
        );
    let buttons = col()
        .w_full()
        .max_w(334.0)
        .mt(40.0)
        .gap(8.0)
        .child(upload_button(
            p,
            "welcome-upload-existing",
            &icons::DOWNLOAD,
            "Upload your existing library",
        ))
        .child(upload_button(
            p,
            "welcome-upload-first",
            &icons::IMAGE_ADD,
            "Upload your first photo",
        ));
    let card = col()
        .key("welcome-card")
        .w_full()
        .max_w(600.0)
        .h(card_h)
        .mt(card_mt)
        .offset(0.0, -28.0)
        .fill(p.paper)
        // web/apps/photos/src/components/gallery/sections/albums/GalleryEmptyState.tsx:77.
        .box_shadow(Shadow {
            y: 12.0,
            blur: 24.0,
            spread: -18.0,
            color: Color::BLACK.alpha(0.08),
            ..Shadow::default()
        })
        .radius(card_r)
        .px(pad_x)
        .pt(card_pt)
        .pb(20.0)
        .items_center()
        .child(art)
        .child(heading)
        .child(
            text("Store and share your memories with full privacy")
                .font(subtitle)
                .color(p.text)
                .mt(28.0),
        )
        .child(buttons);
    // The outer `px` switches at `md` (900), independently of scrubber visibility.
    col()
        .key("gallery-empty")
        .justify_center()
        // GallerySectionLayout.tsx:80-86 overrides background.default inside the card.
        .fill(p.card)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(if width == Width::Wide { 24.0 } else { 16.0 })
        .items_center()
        .child(backdrop(p))
        .child(card)
}

/// One of the welcome card's upload buttons, drawn disabled: there is no upload flow yet
/// (docs/parity/ledger.md), so it takes no focus and runs nothing.
fn upload_button(p: &Palette, key: &'static str, glyph: &'static Icon, label: &str) -> El {
    row()
        .key(key)
        .role("button")
        .label(label)
        .disabled(true)
        .w_full()
        .h(52.0)
        .radius(20.0)
        .fill(p.fill_faint)
        .items_center()
        .justify_center()
        .gap(14.0)
        .child(icon(glyph, 20.0).color(p.text_muted))
        .child(text(label).font(type_::SMALL_LINE).color(p.text_muted))
}

/// The dimmed skeleton behind the welcome card: GalleryEmptyState.tsx renders
/// GalleryLoadingSkeleton as its backdrop; the fade mask is deferred (docs/parity/ledger.md).
fn backdrop(p: &Palette) -> El {
    el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .opacity(0.3)
        .a11y_hidden()
        .child(skeleton(p))
}

/// Our empty-cache load is still running: the title and grid skeleton the official app shows while
/// `isFirstLoad` (GalleryLoadingSkeleton.tsx: 104×24 and 64×14 header blocks, a 112×14 date
/// row, then square tiles at the timeline's width-dependent column count and 4 pt gap).
/// Its blocks use `fill.faint` here; the light first-load fainter fill and pulse are deferred.
fn loading_screen(p: &Palette) -> El {
    col()
        .key("gallery-loading")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(skeleton(p))
}

fn skeleton(p: &Palette) -> El {
    // GalleryLoadingSkeleton.tsx:38-82 uses the same grid sizing as the real timeline,
    // covering the measured viewport with square tiles (not a fixed 4×5 stretched grid).
    let [width, height] = rune::memo::layout_size("gallery-skeleton").unwrap_or([0.0; 2]);
    let layout = crate::layout::Grid::for_width(width);
    let block = |w: f32, h: f32| el().w(w).h(h).radius(radius::TILE).fill(p.fill_faint);
    let mut grid = col().w_full().gap(GAP);
    for _ in 0..(height / layout.tile_row()).ceil() as usize {
        let mut lane = row().w_full().h(layout.tile).gap(GAP);
        for _ in 0..layout.columns {
            lane = lane.child(block(layout.tile, layout.tile));
        }
        grid = grid.child(lane);
    }
    col()
        .key("gallery-skeleton")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .clip_rounded(0.0)
        .px(layout.padding)
        .child(
            col()
                .h(72.0)
                .pt(4.0)
                .gap(8.0)
                .child(block(104.0, 24.0))
                .child(block(64.0, 14.0)),
        )
        .child(block(112.0, 14.0).mb(12.0))
        .child(grid)
}

fn build_row<S: 'static>(g: &Gallery, p: &Palette, i: usize, lens_mut: fn(&mut S) -> &mut Gallery) -> El {
    let LayoutState::Measured(l) = &g.model.layout else {
        return el();
    };
    let grid = &l.grid;
    let base = row().w_full().h(l.rows[i].height(grid)).px(grid.padding).gap(GAP);
    match &l.rows[i] {
        Row::Title => col()
            .w_full()
            .h(l.rows[i].height(grid))
            .px(grid.padding)
            .child(text("All").font(type_::H3_GALLERY).color(p.text))
            .child(
                text(memories(g.model.items.len()))
                    .font(type_::SMALL_LINE)
                    .color(p.text_muted),
            ),
        Row::Dates(cells) => {
            let mut r = base.items_center();
            let selecting = g.model.selection.is_selecting();
            for (k, cell) in cells.iter().enumerate() {
                if k > 0 {
                    r = r.child(el().w(GROUP_SPACER).h(1.0));
                }
                let day = g.model.items[cell.first].day;
                let label = g.model.calendar.label(day);
                let mut cell_el = row().items_center().h_full();
                let mut text_w = grid.span_width(cell.span);
                if selecting {
                    let checked = g.model.selection.day_selection(&g.model.items, day) == DaySelection::All;
                    cell_el = cell_el.child(day_checkbox(p, day, checked, lens_mut));
                    text_w -= 28.0;
                }
                cell_el = cell_el.child(
                    text(label)
                        .w(text_w.max(0.0))
                        .font(type_::DATE_HEADER)
                        .color(p.text_muted)
                        .truncate(),
                );
                r = r.child(cell_el);
            }
            r
        }
        Row::Tiles(groups) => {
            let mut r = base.items_start();
            for (k, group) in groups.iter().enumerate() {
                if k > 0 {
                    r = r.child(el().w(GROUP_SPACER).h(1.0));
                }
                for index in group.clone() {
                    r = r.child(tile(g, p, g.model.items[index], grid.tile, lens_mut));
                }
            }
            r
        }
    }
}

impl Gallery {
    /// A tile press asks the app (next poll) to open the viewer (`handleThumbnailClick`).
    pub fn open(&mut self, id: i64) {
        self.opened = Some(id);
    }
    pub fn take_opened(&mut self) -> Option<i64> {
        self.opened.take()
    }
}

/// The focus key of a tile, so the app can return focus to it when the viewer closes.
pub fn tile_key(id: i64) -> String {
    format!("tile-{id}")
}

/// A pressable tile: click, or Enter/Space when focused, opens the viewer on it
/// (FileList.tsx:794 `onClick={() => onItemClick(index)}` at ente 82415edd). Electron's tiles
/// are not keyboard-focusable; this one is, an intentional improvement (docs/parity/ledger.md).
fn tile<S: 'static>(g: &Gallery, p: &Palette, item: Item, size: f32, lens_mut: fn(&mut S) -> &mut Gallery) -> El {
    let id = item.id;
    let selected = g.model.selection.contains(id);
    // Official handleClick (FileList.tsx:1189-1199): while selecting, a tile press
    // toggles (Shift ranges); otherwise it opens the viewer. The read of
    // `is_selecting` routes the press; the mutation goes through the machine.
    let mut t = el()
        .key(tile_key(id))
        .role("button")
        .focusable(true)
        .press_on_return()
        .hover_group_pointer()
        .on_press_tx(move |s: &mut S, tx| {
            let gallery = lens_mut(s);
            if gallery.model.selection.is_selecting() {
                let shift = tx.mods().shift;
                gallery.selection_event(SelectionEvent::TilePressed { id, shift });
            } else {
                gallery.open(id);
            }
        })
        .size(size, size)
        .radius(radius::TILE)
        .fill(p.fill_faint);
    if let Some(tile) = g.model.tiles.get(&item.id) {
        t = t.pixels(&tile.pixels);
    }
    // The official grid overlays only videos and live photos (FileList.tsx:1246-1253), and the
    // tile's accessible name carries the kind the decorative glyph cannot speak.
    t = match item.kind {
        FileKind::Video => t
            .label("Video")
            .child(file_type_badge(item.id, &icons::PLAY_CIRCLE_OUTLINE)),
        FileKind::LivePhoto => t
            .label("Live photo")
            .child(file_type_badge(item.id, &icons::ALBUM_OUTLINED)),
        FileKind::Image => t.label("Photo"),
        FileKind::Unknown => t.label("File"),
    };
    // SelectedOverlay (FileList.tsx:1449): a 2 pt accent border over the tile.
    if selected {
        t = t.child(
            el().key(format!("tile-selected-{id}"))
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .radius(radius::TILE)
                .border(2.0, p.accent)
                .a11y_hidden(),
        );
    }
    t.child(tile_checkbox::<S>(p, id, selected, lens_mut))
}

/// The tile checkbox: official `Check` (FileList.tsx:1230-1235, style `:1324-1419`) — a 31 pt hit
/// box at the top-left with a 19 pt circle inset 6 pt, invisible until the
/// tile is hovered (opacity 0.5) or the file is selected (accent, opacity 1).
/// `hover_group_pointer` on the tile + `group_opacity` here is the CSS
/// `&:hover input[type=checkbox]` rule.
fn tile_checkbox<S: 'static>(p: &Palette, id: i64, selected: bool, lens_mut: fn(&mut S) -> &mut Gallery) -> El {
    let mut circle = el().size(19.0, 19.0).radius(9.5).center();
    if selected {
        circle = circle
            .fill(p.accent)
            .child(icon(&icons::CHECK, 12.0).color(Color::WHITE));
    } else {
        circle = circle.fill(Color::WHITE.alpha(0.85));
    }
    let mut hit = el()
        .key(format!("tile-select-{id}"))
        .role("checkbox")
        .label(if selected { "Deselect photo" } else { "Select photo" })
        .focusable(true)
        .absolute(0.0, 0.0)
        .size(31.0, 31.0)
        .px(6.0)
        .py(6.0)
        .on_press_tx(move |s: &mut S, tx| {
            let shift = tx.mods().shift;
            lens_mut(s).selection_event(SelectionEvent::CheckboxPressed { id, shift });
        })
        .child(circle);
    if !selected {
        hit = hit.group_opacity(0.0, 0.5);
    }
    hit
}

/// The date-row select-all checkbox (FileList.tsx:749 `showGroupCheckbox`):
/// shown only while selecting, checked when the whole day is selected.
fn day_checkbox<S: 'static>(
    p: &Palette,
    day: jiff::civil::Date,
    checked: bool,
    lens_mut: fn(&mut S) -> &mut Gallery,
) -> El {
    let mut circle = el().size(16.0, 16.0).radius(8.0).center();
    if checked {
        circle = circle
            .fill(p.accent)
            .child(icon(&icons::CHECK, 10.0).color(Color::WHITE));
    } else {
        circle = circle.fill(Color::TRANSPARENT).border(1.5, p.text_muted);
    }
    el().key(format!("day-select-{day}"))
        .role("checkbox")
        .label(if checked {
            "Deselect all photos this day"
        } else {
            "Select all photos this day"
        })
        .focusable(true)
        .size(24.0, 24.0)
        .mr(4.0)
        .center()
        .on_press(move |s: &mut S| {
            lens_mut(s).selection_event(SelectionEvent::DayTogglePressed { day });
        })
        .child(circle)
}

/// MUI `Close` glyph, as the sidebar draws it (apps/desktop/src/sidebar.rs).
static CLOSE: Icon = Icon {
    name: "ente-close",
    view: 24.0,
    body: r#"<path d="M19 6.41 17.59 5 12 10.59 6.41 5 5 6.41 10.59 12 5 17.59 6.41 19 12 13.41 17.59 19 19 17.59 13.41 12z" fill="currentColor"/>"#,
};

/// The selection action bar (`SelectedFileOptions.tsx:373-440`): close, count
/// (`selected_count`/`selected_and_yours_count`, translation.json:223-224), All, Archive and
/// Move to trash. Archive acts at once upstream; trash confirms in the file-ops machine (T4).
/// Mutation actions disable while `actions` is `Pending` (one in-flight slot).
fn selection_bar<S: 'static>(
    g: &Gallery,
    p: &Palette,
    actions: SelectionActions,
    lens_mut: fn(&mut S) -> &mut Gallery,
) -> El {
    let state = &g.model.selection;
    let count = state.count();
    let label = match g.model.user_id {
        Some(user) if state.own_count(user) != count => {
            format!("{} selected ({} yours)", grouped(count), grouped(state.own_count(user)))
        }
        _ => format!("{} selected", grouped(count)),
    };
    let all = state.all_selected(&g.model.items);
    let pending = actions == SelectionActions::Pending;
    row()
        .key("gallery-selection-bar")
        .role("toolbar")
        .label("Selection actions")
        .w_full()
        .px(space::GRID_PADDING)
        .py(6.0)
        .child(
            row()
                .w_full()
                .h(44.0)
                .px(8.0)
                .gap(8.0)
                .items_center()
                .radius(radius::BUTTON)
                .fill(p.paper2)
                .child(
                    el().key("gallery-selection-close")
                        .role("button")
                        .label("Close")
                        .focusable(true)
                        .size(32.0, 32.0)
                        .radius(radius::BUTTON)
                        .center()
                        .hover_fill(p.fill_faint_hover)
                        .on_press(move |s: &mut S| {
                            lens_mut(s).selection_event(SelectionEvent::ClearRequested);
                        })
                        .child(icon(&CLOSE, 18.0).color(p.text)),
                )
                .child(
                    text(label)
                        .key("gallery-selection-count")
                        .font(type_::SMALL)
                        .color(p.text)
                        .truncate(),
                )
                .child(bar_button(
                    p,
                    "gallery-selection-all",
                    if all { "Deselect all" } else { "Select all" },
                    p.text,
                    false,
                    lens_mut,
                    move |g: &mut Gallery| {
                        if all {
                            g.selection_event(SelectionEvent::ClearRequested);
                        } else {
                            g.selection_event(SelectionEvent::SelectAll);
                        }
                    },
                ))
                .child(el().grow(1.0).min_w(0.0))
                .child(bar_button(
                    p,
                    "gallery-selection-archive",
                    "Archive",
                    if pending { p.text_faint } else { p.text },
                    pending,
                    lens_mut,
                    |g: &mut Gallery| {
                        g.selection_event(SelectionEvent::ActionArchive);
                    },
                ))
                .child(bar_button(
                    p,
                    "gallery-selection-trash",
                    "Move to trash",
                    if pending { p.text_faint } else { p.danger },
                    pending,
                    lens_mut,
                    |g: &mut Gallery| {
                        g.selection_event(SelectionEvent::ActionMoveToTrash);
                    },
                )),
        )
}

/// One text action in the selection bar. A disabled action drops its press handler
/// and focus target, so a pending mutation cannot be dispatched twice.
fn bar_button<S: 'static>(
    p: &Palette,
    key: &'static str,
    label: &'static str,
    color: Color,
    disabled: bool,
    lens_mut: fn(&mut S) -> &mut Gallery,
    act: impl Fn(&mut Gallery) + 'static,
) -> El {
    let button = el()
        .key(key)
        .role("button")
        .label(label)
        .focusable(!disabled)
        .disabled(disabled)
        .h(32.0)
        .px(10.0)
        .radius(radius::BUTTON)
        .center()
        .child(text(label).font(type_::SMALL).color(color));
    if disabled {
        return button;
    }
    button
        .hover_fill(p.fill_faint_hover)
        .on_press(move |s: &mut S| act(lens_mut(s)))
}

/// The official `FileTypeIndicatorOverlay` and its white glyph (FileList.tsx:1246-1253,
/// 1427-1439): a full-tile 315deg scrim, from rgba(0,0,0,0.14) through rgba(0,0,0,0.05) at
/// 30% to transparent at 50%, with the 20 pt icon 5 pt from the bottom-right. The glyph is
/// hidden from accessibility; the tile's label names the kind.
fn file_type_badge(id: i64, glyph: &'static Icon) -> El {
    el().key(format!("badge-{id}"))
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .px(5.0)
        .py(5.0)
        .justify_end()
        .items_end()
        .clip_rounded(radius::TILE)
        .linear_gradient(
            // CSS 315deg runs bottom-right to top-left.
            std::f32::consts::PI * 7.0 / 4.0,
            [
                (0.0, Color::BLACK.alpha(0.14)),
                (0.3, Color::BLACK.alpha(0.05)),
                (0.5, Color::TRANSPARENT),
            ],
        )
        .a11y_hidden()
        .child(icon(glyph, 20.0).color(Color::WHITE))
}
