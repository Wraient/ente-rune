//! Album content for overview and special-section entries. The host owns navigation,
//! ticket allocation, the local calendar and the shared thumbnail pool.
use crate::page::{AlbumPageState as State, Header, Window};
use crate::page_layout::{self, GAP, Grid, Row};
use ente_ui::{
    GridThumbnails, icons,
    tokens::{Palette, Width, radius, space, type_},
};
use rune::{El, GrowthSpec, Icon, ScrollSpec, col, el, icon, row, text};
use std::{borrow::Cow, rc::Rc};

pub trait PageHost: GridThumbnails {
    fn page(&self) -> &State;
    fn controls(&self, _p: &Palette) -> Option<El> {
        None
    }
    fn viewport(&self, content: El, _p: &Palette) -> El {
        content
    }
    fn back(&mut self);
    fn retry(&mut self);
    /// Logical viewport width and device scale.
    fn metrics(&self) -> [f32; 2];
    fn resize(&mut self, metrics: [f32; 2]) -> bool;
}

static BACK: Icon = Icon {
    name: "ente-back",
    view: 24.0,
    body: r#"<path d="M20 11H7.83l5.59-5.59L12 4l-8 8 8 8 1.41-1.41L7.83 13H20z" fill="currentColor"/>"#,
};

/// A section can supply its own pressable photo, retaining the page's virtual rows.
pub type Photo<S> = fn(&S, i64, f32, &Palette) -> El;

pub fn view<S: 'static, H: PageHost>(
    host: &H,
    p: &Palette,
    width: Width,
    lens: fn(&S) -> &H,
    lens_mut: fn(&mut S) -> &mut H,
    day: impl Fn(i64) -> String,
    photo: Option<Photo<S>>,
) -> Option<El> {
    let (summary, body) = match host.page() {
        State::Closed => return None,
        State::Resolving { header, .. } | State::ChangingAfterSync { header, .. } | State::Loading { header, .. } => {
            (header, loading(host.metrics()[0], p))
        }
        State::Failed { header, .. } => (header, failed(p, lens_mut)),
        State::Ready(window) | State::Changing { window, .. } => {
            let body = if window.tiles.is_empty() {
                empty(p, width)
            } else {
                host.viewport(grid(window, host.metrics(), p, lens, lens_mut, day, photo), p)
            };
            (&window.header, body)
        }
    };
    Some(
        col()
            .key("album-page")
            .grow(1.0)
            .min_h(0.0)
            .w_full()
            .child(header(summary, host, p, width, lens_mut))
            .child(
                col()
                    .key("album-page-body")
                    .grow(1.0)
                    .min_h(0.0)
                    .w_full()
                    .on_layout_tx(move |s: &mut S, rect, tx| {
                        if !lens_mut(s).resize([rect[2], tx.scale()]) {
                            tx.live_only();
                        }
                    })
                    .child(body),
            ),
    )
}

// 82415edd web/apps/photos/src/components/collections/CollectionHeader.tsx:162-205,
// web/packages/new/photos/components/gallery/ListHeader.tsx:58-78,169-177.
fn header<S: 'static, H: PageHost>(
    h: &Header,
    host: &H,
    p: &Palette,
    width: Width,
    lens_mut: fn(&mut S) -> &mut H,
) -> El {
    let mut bar = row()
        .key("album-page-header")
        .w_full()
        .h(72.0)
        .px(space::GRID_PADDING)
        .gap(16.0)
        .child(
            el().size(40.0, 40.0)
                .key("album-page-back")
                .role("button")
                .label("Back")
                .focusable(true)
                .press_on_return()
                .focus_ring(1.0, 2.0, p.accent)
                .radius(20.0)
                .hover_fill(p.fill_faint)
                .center()
                .child(icon(&BACK, 20.0).color(p.text))
                .on_press(move |s: &mut S| lens_mut(s).back()),
        );
    // CollectionHeader.tsx:118,174-185 and web/packages/new/photos/components/Tiles.tsx:57-66
    // keep the same faint square for a missing cover and a pending thumbnail.
    if width != Width::Narrow {
        let mut cover = el()
            .key("album-page-cover")
            .size(54.0, 54.0)
            .radius(12.0)
            .fill(p.fill_faint)
            .a11y_hidden();
        if let Some(pixels) = h.cover_file_id.and_then(|id| host.tile_pixels(id)) {
            cover = cover.pixels(pixels);
        }
        bar = bar.child(cover);
    }
    let bar = bar.child(
        col()
            .min_w(0.0)
            .grow(1.0)
            .gap(2.0)
            .child(text(h.name.clone()).font(type_::H3_GALLERY).color(p.text).truncate())
            .child(text(memories(h.file_count)).font(type_::SMALL_LINE).color(p.text_muted)),
    );
    if let Some(menu) = host.controls(p) {
        bar.child(menu)
    } else {
        bar
    }
}

// 82415edd web/packages/base/locales/en-US/translation.json:547-549
fn memories(count: u64) -> String {
    match count {
        0 => "No memories".into(),
        1 => "1 memory".into(),
        n => {
            let mut digits = n.to_string();
            for i in (1..digits.len()).rev().skip(2).step_by(3) {
                digits.insert(i, ',');
            }
            format!("{digits} memories")
        }
    }
}

/// Virtual row to restore when a backwards seek prepends a window of photos.
/// Use the same date packing and column count as the grid, including short days.
pub fn anchor_row(window: &Window, width: f32, absolute: usize, day: impl Fn(i64) -> String) -> Option<String> {
    let grid = Grid::new(width - crate::layout::SCROLLBAR_WIDTH);
    let rows = page_layout::rows(&window.tiles, window.header.sort_by, grid, day);
    let index = absolute
        .saturating_sub(window.offset)
        .min(window.tiles.len().saturating_sub(1));
    let i = rows.iter().position(|row| row.indices().any(|n| n == index))?;
    Some(format!("album-row-{}-{}-{i}", window.header.id, window.offset))
}

fn grid<S: 'static, H: PageHost>(
    window: &Window,
    [width, scale]: [f32; 2],
    p: &Palette,
    lens: fn(&S) -> &H,
    lens_mut: fn(&mut S) -> &mut H,
    day: impl Fn(i64) -> String,
    photo: Option<Photo<S>>,
) -> El {
    let grid = Grid::new(width - crate::layout::SCROLLBAR_WIDTH);
    let rows = Rc::new(page_layout::rows(&window.tiles, window.header.sort_by, grid, day));
    let mounted = Rc::clone(&rows);
    let palette = *p;
    let offset = window.offset;
    let album = window.header.id;
    let content = col()
        .key("album-page-rows")
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_rows(
            rows.len(),
            grid.tile + GAP,
            move |_: &S, i| Cow::Owned(format!("album-row-{album}-{offset}-{i}")),
            move |s: &S, i| {
                let host = lens(s);
                let Some(window) = current(host.page()) else {
                    return el();
                };
                build_row(&mounted[i], window, grid, host, &palette, |id| {
                    photo.map(|f| f(s, id, grid.tile, &palette))
                })
            },
        )
        .virtual_overscan(0.35, 0.2)
        .on_visible_rows(move |s: &mut S, range| {
            let host = lens_mut(s);
            let Some(window) = current(host.page()) else {
                return false;
            };
            let ids = range
                .filter_map(|i| rows.get(i))
                .flat_map(Row::indices)
                .filter_map(|i| window.tiles.get(i))
                .map(|t| t.id)
                .collect();
            host.show_tiles(ids, grid.tile, scale)
        });
    col()
        .key("album-page-viewport")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .child(content)
}

fn current(state: &State) -> Option<&Window> {
    match state {
        State::Ready(window) | State::Changing { window, .. } => Some(window),
        State::Closed
        | State::Resolving { .. }
        | State::Loading { .. }
        | State::Failed { .. }
        | State::ChangingAfterSync { .. } => None,
    }
}

// 82415edd web/apps/photos/src/components/FileList.tsx:315-370,1215-1219.
// Multi-day lanes leave a 44 pt column plus the two normal gaps between groups.
fn build_row(
    r: &Row,
    window: &Window,
    grid: Grid,
    host: &impl PageHost,
    p: &Palette,
    custom: impl Fn(i64) -> Option<El>,
) -> El {
    let mut lane = row().w_full().px(space::GRID_PADDING).gap(44.0 + 2.0 * GAP);
    match r {
        Row::Dates(dates) => {
            lane = lane.h(48.0).items_center();
            for (label, span) in dates {
                lane = lane.child(
                    text(label.clone())
                        .w(grid.span(*span))
                        .font(type_::DATE_HEADER)
                        .color(p.text_muted)
                        .truncate(),
                );
            }
        }
        Row::Photos(groups) => {
            lane = lane.h(grid.tile + GAP).items_start();
            for group in groups {
                let mut items = row().gap(GAP);
                for tile in &window.tiles[group.clone()] {
                    if let Some(photo) = custom(tile.id) {
                        items = items.child(photo);
                        continue;
                    }
                    let mut photo = block(grid.tile, p).key(format!("album-photo-{}", tile.id));
                    if let Some(pixels) = host.tile_pixels(tile.id) {
                        photo = photo.pixels(pixels);
                    }
                    items = items.child(photo);
                }
                lane = lane.child(items);
            }
        }
    }
    lane
}

fn block(size: f32, p: &Palette) -> El {
    el().size(size, size).radius(radius::TILE).fill(p.fill_faint)
}

fn loading(width: f32, p: &Palette) -> El {
    let grid = Grid::new(width - crate::layout::SCROLLBAR_WIDTH);
    let mut body = col()
        .key("album-page-loading")
        .label("Loading album")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .clip_rounded(0.0)
        .px(space::GRID_PADDING)
        .gap(GAP);
    for _ in 0..3 {
        let mut lane = row().gap(GAP).h(grid.tile);
        for _ in 0..grid.columns {
            lane = lane.child(block(grid.tile, p));
        }
        body = body.child(lane);
    }
    body
}

fn failed<S: 'static, H: PageHost>(p: &Palette, lens_mut: fn(&mut S) -> &mut H) -> El {
    col()
        .key("album-page-failed")
        .w_full()
        .grow(1.0)
        .center()
        .gap(16.0)
        .child(text("Couldn’t load this album").font(type_::BODY).color(p.text))
        .child(
            el().key("album-page-retry")
                .role("button")
                .label("Retry")
                .focusable(true)
                .press_on_return()
                .focus_ring(1.0, 2.0, p.accent)
                .radius(radius::BUTTON)
                .fill(p.fill_faint)
                .hover_fill(p.fill_faint_hover)
                .px(20.0)
                .py(10.0)
                .child(text("Retry").font(type_::BUTTON_SMALL).color(p.text))
                .on_press(move |s: &mut S| lens_mut(s).retry()),
        )
}

// 82415edd web/apps/photos/src/components/FileList.tsx:373-386 and
// web/apps/photos/src/components/gallery/sections/albums/AlbumEmptyState.tsx:7-66.
fn empty(p: &Palette, width: Width) -> El {
    let title = if width == Width::Narrow {
        rune::TextStyle::new(28.0, 600.0)
            .lh(37.33)
            .family(ente_ui::fonts::OUTFIT)
    } else {
        type_::EMPTY_TITLE
    };
    col()
        .key("album-page-empty")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .center()
        .gap(30.31)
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
        .child(text("Nothing to see here").font(title).color(p.text))
}
