//! Rendering for the search dialog and result grid over [`crate::screen::SearchScreen`].
//!
//! Official at rev `82415edd`, `SearchBar.tsx`: the 621 pt card with 20 pt padding, radius 20
//! and `rgba(0,0,0,0.55)` backdrop (`:152-191`); the 52 pt control with the `search_hint`
//! placeholder (`:548-565,685-707`); the 320 pt menu list 24 pt below (`:570-591`); 56 pt rows
//! with a 40 pt cover or glyph, `type · count`, up to three 36 pt previews and the chevron
//! (`:763-868`); the "↑ ↓ to navigate · Enter to select" footer (`:460-479`); the duck and
//! `search_no_matches`/`search_try_another` (`:505-529`). The grid is the gallery's, headed
//! `Search results` (`components/gallery/index.tsx:57-100`), with the album empty state
//! (`FileList.tsx:373-383`, `AlbumEmptyState.tsx:9-119`).

use std::borrow::Cow;

use ente_store::File as StoreFile;
use ente_sync::{SearchMatch, SearchSuggestion};
use ente_ui::icons;
use ente_ui::tokens::{Palette, radius, space, type_};
use rune::{
    Align, Color, El, GrowthSpec, Icon, Key, KeyEvent, ScrollSpec, Shadow, col, el, icon, row, text, text_input,
};

use crate::machine::{DialogPhase, Results, ResultsPhase, SearchEvent, SearchState};
use crate::screen::{SearchScreen, tile_row};

pub const VIEWPORT_SEARCH: &str = "search-viewport";

/// 621 pt card, 52 pt input (`SearchBar.tsx:169,548-556`) and the 320 pt menu list this window
/// height resolves to (`100dvh - 280` clamped to 320, `SearchBar.tsx:579-591`).
const DIALOG_WIDTH: f32 = 621.0;
const INPUT_HEIGHT: f32 = 52.0;
const MENU_HEIGHT: f32 = 320.0;

/// The official Material glyphs (`SearchBar.tsx:14-17`): `ArrowForwardIos`, `CalendarMonth`, `Image`.
static CHEVRON: Icon = Icon {
    name: "ente-chevron-right",
    view: 24.0,
    body: r#"<path d="M6.23 20.23 8 22l10-10L8 2 6.23 3.77 14.46 12z" fill="currentColor"/>"#,
};
static CALENDAR: Icon = Icon {
    name: "ente-calendar",
    view: 24.0,
    body: r#"<path d="M20 3h-1V1h-2v2H7V1H5v2H4c-1.1 0-2 .9-2 2v16c0 1.1.9 2 2 2h16c1.1 0 2-.9 2-2V5c0-1.1-.9-2-2-2zm0 18H4V10h16v11zM7 12h5v5H7z" fill="currentColor"/>"#,
};
static IMAGE: Icon = Icon {
    name: "ente-image",
    view: 24.0,
    body: r#"<path d="M21 19V5c0-1.1-.9-2-2-2H5c-1.1 0-2 .9-2 2v14c0 1.1.9 2 2 2h14c1.1 0 2-.9 2-2zM8.5 13.5l2.5 3.01L14.5 12l4.5 6H5l3.5-4.5z" fill="currentColor"/>"#,
};

/// The dialog and, behind it, the result body when one shows.
pub fn search_view<S: 'static>(
    s: &SearchScreen,
    p: &Palette,
    lens: fn(&S) -> &SearchScreen,
    lens_mut: fn(&mut S) -> &mut SearchScreen,
) -> El {
    let mut root = col()
        .key("search-root")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .fill(p.bg)
        .on_layout_tx(move |s: &mut S, rect: [f32; 4], tx| {
            if !lens_mut(s).resized(rect[2]) {
                tx.live_only();
            }
        });
    if let Some(results) = s.results() {
        root = root.child(header(results, p));
        if matches!(results.phase, ResultsPhase::Failed { .. }) {
            root = root.child(error_banner(p, lens_mut));
        }
        root = root.child(viewport(s, results, p, lens, lens_mut));
    }
    if let Some(dialog) = search_dialog_view(s, p, lens, lens_mut) {
        root = root.child(dialog);
    }
    root
}

/// The modal dialog alone, for the shell to layer over the current page while
/// composing with no result body yet (`SearchBar.tsx:152-191`, `keepMounted`):
/// the page underneath stays mounted until a suggestion is accepted.
pub fn search_dialog_view<S: 'static>(
    s: &SearchScreen,
    p: &Palette,
    _lens: fn(&S) -> &SearchScreen,
    lens_mut: fn(&mut S) -> &mut SearchScreen,
) -> Option<El> {
    match s.state() {
        SearchState::Composing { input, phase, .. } => Some(dialog(s, input, phase, p, lens_mut)),
        SearchState::Showing { .. } | SearchState::Idle { .. } => None,
    }
}

/// `Search results` over the chosen suggestion's label and full count (sort menu: gap).
fn header(results: &Results, p: &Palette) -> El {
    col()
        .key("search-header")
        .w_full()
        .px(space::GRID_PADDING)
        .pt(12.0)
        .pb(12.0)
        .child(
            text("Search results")
                .key("search-results-title")
                .font(type_::H6)
                .color(p.text_muted),
        )
        .child(
            text(results.label.clone())
                .key("search-results-label")
                .font(type_::H3_GALLERY)
                .color(p.text)
                .truncate(),
        )
        .child(
            text(memories(results.page.total))
                .key("search-results-count")
                .font(type_::SMALL_LINE)
                .color(p.text_muted),
        )
}

fn error_banner<S: 'static>(p: &Palette, lens_mut: fn(&mut S) -> &mut SearchScreen) -> El {
    let palette = *p;
    row()
        .key("search-error")
        .role("alert")
        .w_full()
        .px(space::GRID_PADDING)
        .py(8.0)
        .gap(12.0)
        .items_center()
        .child(
            text("Couldn't load search results.")
                .font(type_::SMALL)
                .color(palette.text_muted)
                .truncate(),
        )
        .child(el().grow(1.0))
        .child(quiet_button(
            "search-error-retry",
            "Try again",
            palette,
            move |s: &mut S| lens_mut(s).push(SearchEvent::RetryRequested),
        ))
}

fn viewport<S: 'static>(
    s: &SearchScreen,
    results: &Results,
    p: &Palette,
    lens: fn(&S) -> &SearchScreen,
    lens_mut: fn(&mut S) -> &mut SearchScreen,
) -> El {
    let inner = if !s.measured() {
        el()
    } else if matches!(results.phase, ResultsPhase::Loading { .. }) {
        skeleton_grid(s, p)
    } else if s.files().is_empty() {
        // A failed first page is the banner's error, not an empty library.
        if matches!(results.phase, ResultsPhase::Failed { .. }) {
            col().key("search-failed-empty").grow(1.0).min_h(0.0).w_full()
        } else {
            empty_state(p)
        }
    } else {
        grid(s, p, lens, lens_mut)
    };
    col()
        .key(VIEWPORT_SEARCH)
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .scroll(ScrollSpec { stick_bottom: false })
        .child(inner)
}

fn grid<S: 'static>(
    s: &SearchScreen,
    p: &Palette,
    lens: fn(&S) -> &SearchScreen,
    lens_mut: fn(&mut S) -> &mut SearchScreen,
) -> El {
    let palette = *p;
    let tile = s.tile();
    col()
        .key("search-rows")
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_rows(
            s.row_count(),
            tile_row(tile),
            move |s: &S, i| Cow::Owned(lens(s).row_key(i)),
            move |s: &S, i| grid_row(lens(s), &palette, i, lens_mut),
        )
        .virtual_rows_version(s.rows_version)
        .virtual_overscan(0.35, 0.2)
        .on_visible_rows(move |s: &mut S, range| {
            lens_mut(s).set_visible_rows(range.clone());
            lens_mut(s).request_more_if_at_end(range.end)
        })
}

fn grid_row<S: 'static>(s: &SearchScreen, p: &Palette, index: usize, lens_mut: fn(&mut S) -> &mut SearchScreen) -> El {
    let mut lane = row()
        .w_full()
        .h(tile_row(s.tile()))
        .px(space::GRID_PADDING)
        .gap(4.0)
        .items_start();
    for file in &s.files()[s.row_range(index)] {
        lane = lane.child(tile(s, p, file, s.tile(), lens_mut));
    }
    lane
}

/// A pressable result tile: click or Enter opens the viewer (the gallery tile behavior,
/// `FileList.tsx:794`); kind badges follow `FileList.tsx:1246-1253`.
fn tile<S: 'static>(
    s: &SearchScreen,
    p: &Palette,
    file: &StoreFile,
    size: f32,
    lens_mut: fn(&mut S) -> &mut SearchScreen,
) -> El {
    let id = file.id;
    let label = match file.kind.as_str() {
        "video" => "Video",
        "livephoto" => "Live photo",
        "image" => "Photo",
        _ => "File",
    };
    let mut t = el()
        .key(format!("search-tile-{id}"))
        .role("button")
        .label(label)
        .focusable(true)
        .press_on_return()
        .hover_group_pointer()
        .on_press(move |s: &mut S| lens_mut(s).open(id))
        .size(size, size)
        .radius(radius::TILE)
        .fill(p.fill_faint);
    if let Some(pixels) = s.thumb(id) {
        t = t.pixels(pixels);
    }
    let glyph = match file.kind.as_str() {
        "video" => Some(&icons::PLAY_CIRCLE_OUTLINE),
        "livephoto" => Some(&icons::ALBUM_OUTLINED),
        _ => None,
    };
    if let Some(glyph) = glyph {
        t = t.child(
            el().key(format!("search-kind-{id}"))
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .px(5.0)
                .py(5.0)
                .justify_end()
                .items_end()
                .clip_rounded(radius::TILE)
                .linear_gradient(
                    std::f32::consts::PI * 7.0 / 4.0,
                    [
                        (0.0, Color::BLACK.alpha(0.14)),
                        (0.3, Color::BLACK.alpha(0.05)),
                        (0.5, Color::TRANSPARENT),
                    ],
                )
                .a11y_hidden()
                .child(icon(glyph, 20.0).color(Color::WHITE)),
        );
    }
    t
}

fn skeleton_grid(s: &SearchScreen, p: &Palette) -> El {
    let columns = s.columns();
    let tile = s.tile();
    let mut body = col().key("search-loading").w_full().px(space::GRID_PADDING).gap(4.0);
    for r in 0..3 {
        let mut lane = row().w_full().h(tile + 4.0).gap(4.0).items_start();
        for c in 0..columns {
            lane = lane.child(
                el().key(format!("search-skel-{r}-{c}"))
                    .size(tile, tile)
                    .radius(radius::TILE)
                    .fill(p.fill_faint),
            );
        }
        body = body.child(lane);
    }
    body
}

/// The album empty state (`AlbumEmptyState.tsx:9-119`), without its add-photos button.
fn empty_state(p: &Palette) -> El {
    col()
        .key("search-empty-state")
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

/// One event for a dialog key: arrows only with an open menu, Enter accepts, Escape closes;
/// Home/End stay text keys (`SearchBar.tsx:325-330,686-692`).
pub(crate) fn input_key(key: &KeyEvent, menu_open: bool) -> Option<SearchEvent> {
    match key.key {
        Key::Up if menu_open => Some(SearchEvent::SelectionMoved { delta: -1 }),
        Key::Down if menu_open => Some(SearchEvent::SelectionMoved { delta: 1 }),
        Key::Enter => Some(SearchEvent::AcceptRequested),
        Key::Escape => Some(SearchEvent::DismissRequested),
        _ => None,
    }
}

/// The dialog card over the dimmed body (`SearchBar.tsx:152-191`).
fn dialog<S: 'static>(
    s: &SearchScreen,
    input: &str,
    phase: &DialogPhase,
    p: &Palette,
    lens_mut: fn(&mut S) -> &mut SearchScreen,
) -> El {
    let menu_open = !input.trim().is_empty();
    let mut card = col()
        .key("search-dialog-card")
        .role("dialog")
        .label("Search")
        .modal_tx(true, move |s: &mut S, _tx| {
            lens_mut(s).push(SearchEvent::DismissRequested);
        })
        .w(DIALOG_WIDTH)
        .max_h(646.0)
        .padding(20.0)
        .radius(radius::DIALOG)
        .fill(p.bg)
        .border(1.0, p.divider)
        .box_shadow(Shadow {
            y: 24.0,
            blur: 60.0,
            color: Color::BLACK.alpha(0.25),
            ..Shadow::default()
        })
        .child(input_box(s, menu_open, p, lens_mut));
    if menu_open {
        card = card.child(menu(s, phase, p, lens_mut));
    }
    el().key("search-dialog")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(Color::BLACK.alpha(0.55))
        .center()
        .child(card)
}

/// The 52 pt control: a search glyph and the editable query (`SearchBar.tsx:548-565,685-707`).
fn input_box<S: 'static>(
    s: &SearchScreen,
    menu_open: bool,
    p: &Palette,
    lens_mut: fn(&mut S) -> &mut SearchScreen,
) -> El {
    let input = text_input(s.input_edit(), type_::SMALL)
        .key("search-input")
        .label("Search")
        .single_line()
        .grow(1.0)
        .min_w(0.0)
        .align_y(Align::Center)
        .placeholder("Search for albums, dates, descriptions, ...", p.text_faint)
        .caret(p.text, p.accent.alpha(0.25))
        .color(p.text)
        .on_edit(move |s: &mut S| lens_mut(s).input_edit_mut())
        .on_input_change(move |s: &mut S, _tx| {
            let text = lens_mut(s).input_text().to_owned();
            lens_mut(s).push(SearchEvent::InputChanged { text });
        })
        .on_input_key(move |s: &mut S, key: &KeyEvent, tx| {
            if let Some(event) = input_key(key, menu_open) {
                lens_mut(s).push(event);
                // react-select's `MenuList` scrolls its focused option into view as the arrow keys move it
                // (`SearchBar.tsx:763-868`); only an arrow move leaves the list `Ready` with a selection.
                if let SearchState::Composing {
                    phase: DialogPhase::Ready {
                        selected: Some(index), ..
                    },
                    ..
                } = lens_mut(s).state()
                {
                    tx.scroll_into_view(format!("search-suggestion-{index}"));
                }
                true
            } else {
                false
            }
        });
    row()
        .key("search-input-box")
        .w_full()
        .h(INPUT_HEIGHT)
        .px(16.0)
        .gap(8.0)
        .items_center()
        .radius(12.0)
        .fill(p.paper)
        .border(1.0, p.divider)
        .focus_within_ring(1.0, -1.0, p.accent)
        .child(icon(&icons::SEARCH, 20.0).color(p.text_muted))
        .child(input)
}

/// The menu below the input (`SearchBar.tsx:570-591`) and its hint footer (`:460-479`).
fn menu<S: 'static>(
    s: &SearchScreen,
    phase: &DialogPhase,
    p: &Palette,
    lens_mut: fn(&mut S) -> &mut SearchScreen,
) -> El {
    let body = match phase {
        DialogPhase::Empty => el().key("search-menu-empty"),
        DialogPhase::Searching { .. } => {
            let mut list = col().key("search-menu-loading").w_full().h(MENU_HEIGHT).gap(8.0);
            for i in 0..3 {
                list = list.child(
                    el().key(format!("search-skel-row-{i}"))
                        .w_full()
                        .h(56.0)
                        .radius(12.0)
                        .fill(p.fill_faint),
                );
            }
            list
        }
        DialogPhase::Ready { suggestions, .. } if suggestions.is_empty() => no_matches(p),
        DialogPhase::Ready {
            suggestions, selected, ..
        } => suggestion_list(s, suggestions, *selected, p, lens_mut),
        DialogPhase::Failed { .. } => menu_failed(p, lens_mut),
    };
    col().key("search-menu").w_full().mt(24.0).child(body).child(
        col()
            .key("search-hint")
            .w_full()
            .mt(8.0)
            .child(el().w_full().h(1.0).fill(p.divider))
            .child(
                row().w_full().pt(12.0).child(
                    text("↑ ↓ to navigate · Enter to select")
                        .font(type_::MINI)
                        .color(p.text_muted),
                ),
            ),
    )
}

/// `search_no_matches` / `search_try_another` over the official duck (`:505-529`).
fn no_matches(p: &Palette) -> El {
    col()
        .key("search-no-matches")
        .w_full()
        .h(MENU_HEIGHT)
        .center()
        .gap(16.0)
        .child(icon(&icons::DUCK, 100.0).size(130.0, 100.0).a11y_hidden())
        .child(text("No matches found!").font(type_::H3_GALLERY).color(p.text))
        .child(
            text("Try another name, date or description.")
                .font(type_::SMALL)
                .color(p.text_muted),
        )
}

/// The failed suggestions query: the app's inline error and retry (no official surface).
fn menu_failed<S: 'static>(p: &Palette, lens_mut: fn(&mut S) -> &mut SearchScreen) -> El {
    let palette = *p;
    col()
        .key("search-menu-failed")
        .w_full()
        .h(MENU_HEIGHT)
        .center()
        .gap(16.0)
        .child(icon(&icons::ALERT_CIRCLE, 28.0).color(palette.text_muted))
        .child(text("Couldn't search.").font(type_::SMALL).color(palette.text_muted))
        .child(quiet_button(
            "search-menu-retry",
            "Try again",
            palette,
            move |s: &mut S| lens_mut(s).push(SearchEvent::RetryRequested),
        ))
}

fn suggestion_list<S: 'static>(
    s: &SearchScreen,
    suggestions: &[SearchSuggestion],
    selected: Option<usize>,
    p: &Palette,
    lens_mut: fn(&mut S) -> &mut SearchScreen,
) -> El {
    let mut list = col()
        .key("search-suggestions")
        .w_full()
        .h(MENU_HEIGHT)
        .gap(8.0)
        .scroll(ScrollSpec { stick_bottom: false });
    for (index, suggestion) in suggestions.iter().enumerate() {
        list = list.child(suggestion_row(
            s,
            index,
            suggestion,
            selected == Some(index),
            p,
            lens_mut,
        ));
    }
    list
}

/// One suggestion row (`SearchBar.tsx:763-868`): hover highlights, click accepts.
fn suggestion_row<S: 'static>(
    s: &SearchScreen,
    index: usize,
    suggestion: &SearchSuggestion,
    selected: bool,
    p: &Palette,
    lens_mut: fn(&mut S) -> &mut SearchScreen,
) -> El {
    let palette = *p;
    let kind = match &suggestion.matches {
        SearchMatch::Text(_) => "Description",
        SearchMatch::Album { .. } => "Album",
        SearchMatch::Date(_) => "Date",
        SearchMatch::Kind(_) => "File type",
    };
    let count = memories(suggestion.count);
    let label = suggestion.label.clone();
    let has_cover = matches!(suggestion.matches, SearchMatch::Album { .. });
    let mut contents = row()
        .key(format!("search-suggestion-{index}"))
        .role("button")
        .label(format!("{label}, {kind}, {count}"))
        .w_full()
        .min_h(56.0)
        .py(8.0)
        .pl(8.0)
        .pr(12.0)
        .gap(12.0)
        .items_center()
        .radius(12.0)
        .fill(p.paper)
        .border(
            2.0,
            if selected {
                p.accent.alpha(0.55)
            } else {
                Color::TRANSPARENT
            },
        )
        .hover_fill(p.fill_faint)
        .on_hover_change(move |s: &mut S, inside, _tx| {
            if inside {
                lens_mut(s).push(SearchEvent::SuggestionHovered { index });
            }
        })
        .on_press(move |s: &mut S| lens_mut(s).push(SearchEvent::SuggestionActivated { index }));
    contents = contents.child(if has_cover {
        thumb_box(s, suggestion.previews.first(), index, 40.0, 8.0, p)
    } else {
        // Official file-name rows carry the image glyph; the merged text row (name or caption)
        // keeps it, dates the calendar and file types the search glyph (`:685-707`).
        let glyph = match &suggestion.matches {
            SearchMatch::Text(_) => &IMAGE,
            SearchMatch::Date(_) => &CALENDAR,
            SearchMatch::Kind(_) | SearchMatch::Album { .. } => &icons::SEARCH,
        };
        el().size(40.0, 40.0)
            .center()
            .a11y_hidden()
            .child(icon(glyph, 20.0).color(p.text_muted))
    });
    contents = contents.child(
        col()
            .grow(1.0)
            .min_w(0.0)
            .gap(4.0)
            .child(text(label).font(type_::SMALL).color(p.text).wrap())
            .child(
                text(format!("{kind} · {count}"))
                    .font(type_::MINI)
                    .color(p.text_muted)
                    .wrap(),
            ),
    );
    if !has_cover {
        let mut previews = row().gap(4.0).items_center();
        for file in suggestion.previews.iter().take(3) {
            previews = previews.child(thumb_box(s, Some(file), index, 36.0, radius::THUMB, p));
        }
        contents = contents.child(previews);
    }
    contents.child(icon(&CHEVRON, 12.0).color(palette.text_muted))
}

fn thumb_box(s: &SearchScreen, file: Option<&StoreFile>, index: usize, size: f32, corner: f32, p: &Palette) -> El {
    let mut box_el = el()
        .key(format!("search-thumb-{index}-{}", file.map_or(0, |file| file.id)))
        .size(size, size)
        .radius(corner)
        .fill(p.fill_faint)
        .a11y_hidden();
    if let Some(file) = file
        && let Some(pixels) = s.thumb(file.id)
    {
        box_el = box_el.pixels(pixels);
    }
    box_el
}

fn quiet_button<S: 'static>(key: &'static str, label: &str, p: Palette, on_press: impl Fn(&mut S) + 'static) -> El {
    el().key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .press_on_return()
        .px(16.0)
        .py(8.0)
        .radius(radius::BUTTON)
        .fill(p.fill_faint)
        .hover_fill(p.fill_faint_hover)
        .focus_ring(1.0, 2.0, p.accent)
        .child(text(label).font(type_::SMALL).color(p.text))
        .on_press(on_press)
}

/// The en-US `photos_count` plural (`translation.json:547-549`), like the gallery's helper.
pub(crate) fn memories(count: u64) -> String {
    let digits = count.to_string();
    let mut grouped = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(ch);
    }
    match count {
        0 => "No memories".into(),
        1 => "1 memory".into(),
        _ => format!("{grouped} memories"),
    }
}
