//! The Albums overview: a title/count header with the sort control over a sectioned,
//! virtualized tile grid. `AlbumsOverview.tsx:83-93,99-232`: 140/104 pt tiles, 22/12
//! columns, 24/16 rows; tile `AlbumTile.tsx:32-138`: 14/20, 12/16, 13/11 compact, 0.86 hover.
#![forbid(unsafe_code)]
use crate::Albums;
use crate::layout::{AlbumRow, CARD_TEXT_HEIGHT, LayoutState, SCROLLBAR_WIDTH, Viewport, columns_for, tile_metrics};
use crate::machine::{AlbumsEvent, AlbumsState, ReadyData, Section, SortBy, SortCategory};
use crate::sort_menu::SortMenuEvent;
use ente_ui::icons;
use ente_ui::tokens::{Palette, Width, radius, type_};
use rune::{
    Align, Anim, Color, El, GrowthSpec, HasPopup, Icon, ScrollSpec, Shadow, Side, TextStyle, col, el, icon, row,
    spacer, text,
};
use std::borrow::Cow;
/// The scroll viewport's key; its width drives the grid.
pub const VIEWPORT: &str = "albums-viewport";
const PAD: (f32, f32) = (24.0, 14.0);
const HEADER_H: f32 = 54.0;
const NAME_COMPACT: TextStyle = TextStyle::new(13.0, 500.0).lh(20.0).tracking(-0.143);
const SECTION: TextStyle = type_::DATE_HEADER;
/// The overview for app state `S`, reached through `lens`.
pub fn view<S: 'static>(
    a: &Albums,
    p: &Palette,
    lens: fn(&S) -> &Albums,
    lens_mut: fn(&mut S) -> &mut Albums,
    width: Width,
) -> El {
    view_with_scroll(a, p, lens, lens_mut, width, |_| {})
}

pub fn view_with_scroll<S: 'static>(
    a: &Albums,
    p: &Palette,
    lens: fn(&S) -> &Albums,
    lens_mut: fn(&mut S) -> &mut Albums,
    width: Width,
    follow: impl Fn(rune::ScrollPos) + 'static,
) -> El {
    let narrow = width != Width::Wide;
    let sort = a.sort_by();
    let open = a.menu_open();
    let is_loading = matches!(a.state(), AlbumsState::Loading { .. });
    let mut root = col().key("albums").grow(1.0).min_h(0.0).w_full();
    let (count, body) = match a.state() {
        AlbumsState::Loading { .. } => (None, loading(p, narrow)),
        AlbumsState::Empty { .. } => (Some(0), message(p, "No results found", false, lens_mut)),
        AlbumsState::Failed { message: why, .. } => (
            None,
            message(p, &format!("Couldn't load albums ({why})"), true, lens_mut),
        ),
        AlbumsState::Ready(data) => (
            Some(
                data.sections
                    .iter()
                    .find(|section| section.section == Section::Mine)
                    .map_or(0, |section| section.indices.len()),
            ),
            ready(p, lens, lens_mut, data, narrow).on_scroll_offset(follow),
        ),
    };
    root = root.child(header(p, lens_mut, sort, count, is_loading, open, narrow));
    root = root.child(body);
    if open {
        root = root.child(sort_menu(p, lens_mut, sort));
    }
    root
}
fn header<S: 'static>(
    p: &Palette,
    lens_mut: fn(&mut S) -> &mut Albums,
    sort: SortBy,
    count: Option<usize>,
    is_loading: bool,
    open: bool,
    narrow: bool,
) -> El {
    let pad = if narrow { PAD.1 } else { PAD.0 };
    let mut lines = col()
        .gap(2.0)
        .min_w(0.0)
        .child(text("Albums").font(type_::H3_GALLERY).color(p.text).truncate());
    lines = match (count, is_loading) {
        (Some(count), _) => lines.child(text(albums_count(count)).font(type_::SMALL_LINE).color(p.text_muted)),
        (None, true) => lines.child(el().w(64.0).h(14.0).radius(4.0).fill(p.fill_faint)),
        (None, false) => lines,
    };
    row()
        .key("albums-header")
        .w_full()
        .h(HEADER_H)
        .px(pad)
        .items_center()
        .justify_between()
        .gap(12.0)
        .child(lines)
        .child(
            el().key("albums-sort")
                .role("button")
                .label("Sort by")
                .has_popup(HasPopup::Menu)
                .controls("albums-sort-menu")
                .expanded(open)
                .focusable(true)
                .press_on_return()
                .focus_ring(1.0, 2.0, p.accent)
                .size(38.0, 38.0)
                .radius(radius::BUTTON)
                .fill(p.fill_faint)
                .hover_fill(p.fill_faint_hover)
                .center()
                .child(icon(&icons::SORT, 20.0).color(p.text))
                .on_press(move |s: &mut S| {
                    lens_mut(s).sort_menu(SortMenuEvent::Toggle { current: sort });
                }),
        )
}
fn ready<S: 'static>(
    p: &Palette,
    lens: fn(&S) -> &Albums,
    lens_mut: fn(&mut S) -> &mut Albums,
    data: &ReadyData,
    narrow: bool,
) -> El {
    // The viewport mounts before the layout is measured; its first layout reports the width.
    let pad = if narrow { PAD.1 } else { PAD.0 };
    let mut viewport = col()
        .key(VIEWPORT)
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .scroll(ScrollSpec { stick_bottom: false })
        .on_layout_tx(move |s: &mut S, rect: [f32; 4], tx| {
            // Tiles' width: the scrollbar and row side padding leave less than the box.
            let changed = lens_mut(s).handle(
                AlbumsEvent::Resized {
                    width: (rect[2] - SCROLLBAR_WIDTH - 2.0 * pad).max(1.0),
                    scale: tx.scale(),
                    narrow,
                },
                None,
            );
            if !changed {
                tx.live_only();
            }
        });
    let LayoutState::Measured(layout) = &data.layout else {
        return viewport;
    };
    let (tile, _column_gap, row_gap) = tile_metrics(narrow);
    let palette = *p;
    let rows = col()
        .key("albums-rows")
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_rows(
            layout.rows.len(),
            tile + CARD_TEXT_HEIGHT + row_gap,
            move |_s: &S, i| Cow::Owned(format!("albums-row-{i}")),
            move |s: &S, i| build_row(lens(s), &palette, lens_mut, i),
        )
        .on_visible_rows(move |s: &mut S, range| lens_mut(s).handle(AlbumsEvent::VisibleRows(range), None));
    viewport = viewport.child(rows);
    viewport
}
fn build_row<S: 'static>(a: &Albums, p: &Palette, lens_mut: fn(&mut S) -> &mut Albums, i: usize) -> El {
    let AlbumsState::Ready(data) = a.state() else {
        return el();
    };
    let LayoutState::Measured(layout) = &data.layout else {
        return el();
    };
    let Some(album_row) = layout.rows.get(i) else {
        return el();
    };
    let narrow = data.viewport.is_some_and(|viewport: Viewport| viewport.narrow);
    let (tile_w, column_gap, row_gap) = tile_metrics(narrow);
    let pad = if narrow { PAD.1 } else { PAD.0 };
    let base = row().w_full().h(album_row.height(tile_w, row_gap, narrow)).px(pad);
    match album_row {
        AlbumRow::SectionHeader(section) => base
            .items_center()
            .child(text(section.title()).font(SECTION).color(p.text).truncate()),
        AlbumRow::SectionEmpty(_) => base
            .items_center()
            .child(text("No results found").font(type_::SMALL).color(p.text_muted)),
        AlbumRow::TileRow(indices) => {
            let mut tiles = row().w_full().gap(column_gap).items_start();
            for index in indices {
                if let Some(album) = data.albums.get(*index) {
                    tiles = tiles.child(tile(a, p, lens_mut, album, tile_w, narrow));
                }
            }
            base.child(tiles)
        }
    }
}
fn tile<S: 'static>(
    a: &Albums,
    p: &Palette,
    lens_mut: fn(&mut S) -> &mut Albums,
    album: &crate::machine::AlbumEntry,
    size: f32,
    narrow: bool,
) -> El {
    let id = album.id;
    // Cover photo or the official faint `LoadingThumbnail` fill (`AlbumTile.tsx:41-45`, `Tiles.tsx:61-70`).
    let mut cover = el()
        .key(format!("album-cover-{id}"))
        .size(size, size)
        .radius(20.0)
        .fill(p.fill_faint)
        .group_opacity(1.0, 0.86);
    // Bind the admission handle now so the pool's later `Paint` lands in this tile.
    if let AlbumsState::Ready(data) = a.state()
        && let Some(cover_handle) = data.covers.get(&id)
    {
        cover = cover.pixels(&cover_handle.pixels);
    }
    let favorites = album.kind.is_favorites();
    if favorites || album.pinned {
        cover = cover.child(status_pill(favorites, album.pinned));
    }
    let name = if narrow { NAME_COMPACT } else { type_::SMALL_LINE };
    let count = TextStyle::new(if narrow { 11.0 } else { 12.0 }, 500.0).lh(16.0);
    col()
        .key(format!("album-{id}"))
        .role("button")
        .label(album.name.clone())
        .focusable(true)
        .press_on_return()
        .focus_ring(1.0, 2.0, p.accent)
        .w(size)
        .gap(8.0)
        .hover_group_pointer()
        .hover_motion(Anim::INSTANT, Anim::INSTANT)
        .on_press(move |s: &mut S| {
            lens_mut(s).handle(AlbumsEvent::SelectAlbum(id), None);
        })
        .child(cover)
        .child(
            col()
                .w_full()
                .gap(2.0)
                .group_opacity(1.0, 0.86)
                .child(text(album.name.clone()).font(name).color(p.text).truncate())
                .child(
                    text(items_count(album.file_count))
                        .font(count)
                        .color(p.text_muted)
                        .truncate(),
                ),
        )
}
fn status_pill(star: bool, pin: bool) -> El {
    let mut pill = row()
        .pin(Some(10.0), None, None, Some(10.0))
        .gap(4.0)
        .px(6.0)
        .py(3.0)
        .radius(20.0)
        .fill(Color::BLACK.alpha(0.45))
        .items_center()
        .a11y_hidden();
    if star {
        pill = pill.child(icon(&icons::STAR, 14.0).color(Color::WHITE));
    }
    if pin {
        pill = pill.child(icon(&icons::PIN, 14.0).color(Color::WHITE));
    }
    pill
}
fn sort_menu<S: 'static>(p: &Palette, lens_mut: fn(&mut S) -> &mut Albums, sort: SortBy) -> El {
    let mut menu = col()
        .key("albums-sort-menu")
        .role("menu")
        .labelled_by("albums-sort")
        .anchored("albums-sort", Side::Bottom, Align::End, 4.0)
        .modal_tx(true, move |s: &mut S, _tx| {
            lens_mut(s).sort_menu(SortMenuEvent::Close);
        })
        .focus_group()
        .focusable(true)
        .tab_index(-1)
        .shrink()
        .w(220.0)
        .gap(2.0)
        .radius(radius::BUTTON)
        .fill(p.elevated)
        .box_shadow(Shadow {
            y: 12.0,
            blur: 32.0,
            spread: -8.0,
            color: Color::BLACK.alpha(0.24),
            ..Shadow::default()
        })
        .padding(6.0);
    for category in SortCategory::ALL {
        let active = sort.category() == category;
        let mut item = row()
            .key(format!("albums-sort-{}", category.label()))
            .role("menuitem")
            .label(category.label())
            .focusable(true)
            .press_on_return()
            .focus_ring(1.0, 2.0, p.accent)
            .h(40.0)
            .w_full()
            .px(12.0)
            .gap(8.0)
            .radius(8.0)
            .items_center()
            .hover_fill(p.fill_faint_hover)
            .child(text(category.label()).font(type_::SMALL).color(p.text))
            .child(spacer())
            .on_press(move |s: &mut S| {
                lens_mut(s).sort_menu(SortMenuEvent::Pick(category));
            });
        if active {
            let (direction, glyph): (&str, &Icon) = match (category, sort.ascending()) {
                (SortCategory::Name, true) => ("A-Z", &icons::ARROW_UP),
                (SortCategory::Name, false) => ("Z-A", &icons::ARROW_DOWN),
                (_, true) => ("Oldest", &icons::ARROW_UP),
                (_, false) => ("Newest", &icons::ARROW_DOWN),
            };
            item = item
                .child(text(direction).font(type_::MINI).color(p.text_muted))
                .child(icon(glyph, 19.0).color(p.text_muted));
        }
        menu = menu.child(item);
    }
    menu
}
fn loading(p: &Palette, narrow: bool) -> El {
    let [width, height] = rune::memo::layout_size("albums-skeleton").unwrap_or([1000.0, 420.0]);
    let (tile, column_gap, row_gap) = tile_metrics(narrow);
    let pad = if narrow { PAD.1 } else { PAD.0 };
    let columns = columns_for((width - 2.0 * pad - SCROLLBAR_WIDTH).max(tile), tile, column_gap);
    let block = |w: f32, h: f32| el().w(w).h(h).radius(radius::TILE).fill(p.fill_faint);
    let mut grid = col().w_full().px(pad).gap(row_gap);
    for _ in 0..((height / (tile + CARD_TEXT_HEIGHT + row_gap)).ceil() as usize).max(1) {
        let mut lane = row().w_full().gap(column_gap);
        for _ in 0..columns {
            lane = lane.child(
                col()
                    .w(tile)
                    .gap(8.0)
                    .child(block(tile, tile).radius(20.0))
                    .child(block(tile * 0.7, 14.0))
                    .child(block(tile * 0.35, 10.0)),
            );
        }
        grid = grid.child(lane);
    }
    col().key("albums-skeleton").w_full().grow(1.0).min_h(0.0).child(grid)
}
fn message<S: 'static>(p: &Palette, why: &str, retry: bool, lens_mut: fn(&mut S) -> &mut Albums) -> El {
    let mut body = col()
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .center()
        .gap(12.0)
        .px(PAD.0)
        .child(text(why).font(type_::BODY).color(p.text_muted).wrap());
    if retry {
        body = body.child(
            el().key("albums-retry")
                .role("button")
                .label("Retry")
                .focusable(true)
                .press_on_return()
                .focus_ring(1.0, 2.0, p.accent)
                .px(12.0)
                .py(6.0)
                .radius(radius::BUTTON)
                .fill(p.fill_faint)
                .hover_fill(p.fill_faint_hover)
                .child(text("Retry").font(type_::SMALL).color(p.text))
                .on_press(move |s: &mut S| {
                    lens_mut(s).handle(AlbumsEvent::Retry, None);
                }),
        );
    }
    body
}
fn albums_count(count: usize) -> String {
    if count == 1 {
        "1 album".into()
    } else {
        format!("{count} albums")
    }
}
fn items_count(count: u64) -> String {
    if count == 1 {
        "1 item".into()
    } else {
        format!("{count} items")
    }
}
impl Section {
    fn title(self) -> &'static str {
        match self {
            Section::Mine => "Ente",
            Section::SharedByMe => "Shared by you",
            Section::SharedWithYou => "Shared with you",
        }
    }
}
