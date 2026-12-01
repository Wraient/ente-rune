//! The timeline inside the content card: a bounded scroll viewport around `virtual_rows`, so only
//! mounted rows are built, and tiles bound to their pixel handles once.
//!
//! Row anatomy follows web/apps/photos/src/components/FileList.tsx `FileListRow`: inline padding,
//! 4 pt column gap, date groups joined by a 44 pt column, date headers 48 pt high in muted text.

use std::borrow::Cow;

use ente_ui::icons;
use ente_ui::tokens::{Palette, radius, space, type_};
use rune::{El, GrowthSpec, ScrollSpec, col, el, icon, row, text};

use crate::dates::memories;
use crate::layout::{GAP, GROUP_SPACER, Row};
use crate::machine::{GalleryEvent, LayoutState};
use crate::scrubber::{self, Overlays};
use crate::{Gallery, Screen};

/// The scroll viewport's key; its width drives the grid.
pub const VIEWPORT: &str = "gallery-viewport";

/// The gallery for app state `S`, reached through `lens` (handlers get `&mut S`).
pub fn view<S: 'static>(
    g: &Gallery,
    p: &Palette,
    lens: fn(&S) -> &Gallery,
    lens_mut: fn(&mut S) -> &mut Gallery,
    overlays: Overlays,
) -> El {
    match g.screen() {
        Screen::Grid => grid(g, p, lens, lens_mut, overlays, None),
        Screen::Degraded(why) => col()
            .grow(1.0)
            .min_h(0.0)
            .w_full()
            .child(sync_warning(p, &why, lens_mut))
            .child(grid(g, p, lens, lens_mut, overlays, None)),
        // Signed-out placeholder until login UI lands (docs/parity/ledger.md); Starting mirrors
        // web/apps/photos/src/pages/gallery.tsx:53 (`if (!state.user) return <div />`).
        Screen::Empty => grid(g, p, lens, lens_mut, overlays, Some(empty_state(p))),
        Screen::SignedOut => message(p, "Sign in to see your photos"),
        Screen::Starting => message(p, ""),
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

/// The timeline viewport with the scrubber and back-to-top over it; `after` follows the rows
/// inside the viewport (the empty state).
fn grid<S: 'static>(
    g: &Gallery,
    p: &Palette,
    lens: fn(&S) -> &Gallery,
    lens_mut: fn(&mut S) -> &mut Gallery,
    overlays: Overlays,
    after: Option<El>,
) -> El {
    let live = g.scroll.clone();
    let viewport = list(g, p, lens, lens_mut).on_scroll_offset(move |at| live.follow(at));
    let viewport = match after {
        Some(after) => viewport.child(after),
        None => viewport,
    };
    col()
        .key("gallery")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .child(viewport)
        .children(scrubber::overlays(&g.scroll, p, overlays))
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
            move |s: &S, i| build_row(lens(s), &palette, i),
        )
        .virtual_rows_version(layout.version)
        // A third of a viewport mounted either side: enough to hide row mounting while
        // scrolling, without holding far-away tiles (their pixels count against the budget).
        .virtual_overscan(0.35, 0.2)
        .on_visible_rows(move |s: &mut S, range| lens_mut(s).handle(GalleryEvent::VisibleRows(range), None));
    viewport.child(rows)
}

/// No photos yet: the duck on its backdrop over "Nothing to see here", centred in the room
/// under the title (AlbumEmptyState.tsx at `sm`+, its assets in web/apps/photos/public/images/
/// empty-album/; FileList.tsx gives it at least 340). The "Add photos" button waits for upload.
fn empty_state(p: &Palette) -> El {
    // The 265.209 × 215.196 artwork box, its two layers placed by the web's percentages. Each
    // icon draws its viewBox fitted and centred in a square, so its top moves up by half the
    // square's spare height.
    const BOX: (f32, f32) = (265.209, 215.196);
    const BACKDROP: (f32, f32) = (275.979, 204.628);
    const DUCK: (f32, f32) = (215.775, 187.569);
    let art = el()
        .size(BOX.0, BOX.1)
        .a11y_hidden()
        .child(
            icon(&icons::DUCK_BACKDROP, BACKDROP.0)
                .absolute(-0.020305 * BOX.0, 0.050024 * BOX.1 - (BACKDROP.0 - BACKDROP.1) / 2.0),
        )
        .child(icon(&icons::DUCK, DUCK.0).absolute(0.081219 * BOX.0, 0.1079 * BOX.1 - (DUCK.0 - DUCK.1) / 2.0));
    col()
        .key("gallery-empty")
        .w_full()
        .grow(1.0)
        .min_h(340.0)
        .items_center()
        .justify_center()
        .gap(30.31)
        .py(24.0)
        .child(art)
        .child(text("Nothing to see here").font(type_::EMPTY_TITLE).color(p.text))
}

fn build_row(g: &Gallery, p: &Palette, i: usize) -> El {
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
            for (k, cell) in cells.iter().enumerate() {
                if k > 0 {
                    r = r.child(el().w(GROUP_SPACER).h(1.0));
                }
                let label = g.model.calendar.label(g.model.items[cell.first].day);
                r = r.child(
                    text(label)
                        .w(grid.span_width(cell.span))
                        .font(type_::DATE_HEADER)
                        .color(p.text_muted)
                        .truncate(),
                );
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
                    r = r.child(tile(g, p, g.model.items[index].id, grid.tile));
                }
            }
            r
        }
    }
}

fn tile(g: &Gallery, p: &Palette, id: i64, size: f32) -> El {
    let t = el().size(size, size).radius(radius::TILE).fill(p.fill_faint);
    match g.model.tiles.get(&id) {
        Some(tile) => t.pixels(&tile.pixels),
        None => t,
    }
}
