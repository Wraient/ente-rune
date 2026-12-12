//! Search view behaviour over the screen model: the dialog's event mapping, the input cap,
//! hover/click naming live rows, grid paging and viewer requests, and the scene fixtures.
//! These pin user-visible outcomes, not builder wiring; the shell's timer/query routing is S3.

#![forbid(unsafe_code)]

use ente_store::File as StoreFile;
use ente_sync::MAX_SEARCH_TEXT_BYTES;
use ente_sync::{SearchMatch, SearchResults, SearchSuggestion};
use ente_ui::tokens::Palette;
use rune::{App, AppSpec, Env, Key, KeyEvent, Pixels};

use crate::fixture;
use crate::machine::{DialogPhase, Results, ResultsPhase, SearchEffect, SearchEvent, SearchState};
use crate::screen::SearchScreen;
use crate::view::{input_key, memories};

fn file(id: i64) -> StoreFile {
    StoreFile {
        id,
        owner_id: 7,
        title: format!("photo-{id}.jpg"),
        creation_time: 1_700_000_000_000_000 - id * 1_000_000,
        kind: "image".into(),
        width: Some(4000),
        height: Some(3000),
        visibility: "visible".into(),
    }
}

fn showing(files: Vec<StoreFile>, total: u64, next_offset: Option<usize>) -> Results {
    Results {
        query: SearchMatch::Text("x".into()),
        label: "x".into(),
        page: SearchResults {
            files,
            total,
            next_offset,
        },
        phase: ResultsPhase::Ready { attempt: 1 },
    }
}

fn key(key: Key) -> KeyEvent {
    KeyEvent::from(key)
}

#[test]
fn opening_the_dialog_starts_an_empty_composition() {
    let mut screen = SearchScreen::new();
    screen.push(SearchEvent::OpenRequested);
    assert_eq!(
        screen.state(),
        &SearchState::Composing {
            input: String::new(),
            phase: DialogPhase::Empty,
            results: None,
            next_attempt: 1,
        }
    );
    assert_eq!(screen.take_effects(), vec![SearchEffect::FocusInput]);
}

#[test]
fn typing_arms_the_official_debounce() {
    let mut screen = SearchScreen::new();
    screen.push(SearchEvent::OpenRequested);
    screen.take_effects();
    screen.push(SearchEvent::InputChanged { text: "  chr ".into() });
    assert!(matches!(
        screen.state(),
        SearchState::Composing {
            phase: DialogPhase::Searching { attempt: 1 },
            next_attempt: 2,
            ..
        }
    ));
    assert_eq!(screen.input_text(), "  chr ");
    assert_eq!(
        screen.take_effects(),
        vec![SearchEffect::ScheduleSuggestions {
            attempt: 1,
            text: "chr".into(),
            delay_micros: crate::machine::SUGGEST_DELAY_MICROS,
        }]
    );
}

#[test]
fn an_oversized_paste_is_capped_on_a_char_boundary() {
    let mut screen = SearchScreen::new();
    screen.push(SearchEvent::OpenRequested);
    screen.take_effects();
    screen.push(SearchEvent::InputChanged { text: "é".repeat(200) });
    assert_eq!(screen.input_text().len(), MAX_SEARCH_TEXT_BYTES);
    assert!(screen.input_text().is_char_boundary(MAX_SEARCH_TEXT_BYTES));
    let effects = screen.take_effects();
    let [SearchEffect::ScheduleSuggestions { text, .. }] = effects.as_slice() else {
        panic!("expected one suggestions schedule");
    };
    assert_eq!(text, screen.input_text(), "the query carries the capped text");
}

#[test]
fn reopening_over_results_caps_the_restored_label() {
    // An album name over the engine's bound must not schedule a query admission refuses as
    // TooLarge (#206); 200 two-byte chars are cut at the 256-byte boundary.
    let label = "é".repeat(200);
    let mut screen = SearchScreen::new();
    screen.set_state(SearchState::Showing {
        results: Results {
            query: SearchMatch::Album {
                id: 9,
                name: label.clone(),
            },
            label,
            page: SearchResults {
                files: Vec::new(),
                total: 1,
                next_offset: None,
            },
            phase: ResultsPhase::Ready { attempt: 1 },
        },
        next_attempt: 2,
    });
    screen.push(SearchEvent::OpenRequested);
    assert_eq!(screen.input_text().len(), MAX_SEARCH_TEXT_BYTES);
    assert!(screen.input_text().is_char_boundary(MAX_SEARCH_TEXT_BYTES));
    let effects = screen.take_effects();
    assert!(effects.contains(&SearchEffect::FocusInput));
    let scheduled = effects.iter().find_map(|effect| match effect {
        SearchEffect::ScheduleSuggestions { text, .. } => Some(text),
        _ => None,
    });
    assert_eq!(scheduled.map(String::as_str), Some(screen.input_text()));
}

#[test]
fn dialog_keys_map_to_the_s0_events() {
    assert_eq!(
        input_key(&key(Key::Down), true),
        Some(SearchEvent::SelectionMoved { delta: 1 })
    );
    assert_eq!(
        input_key(&key(Key::Up), true),
        Some(SearchEvent::SelectionMoved { delta: -1 })
    );
    assert_eq!(input_key(&key(Key::Enter), true), Some(SearchEvent::AcceptRequested));
    assert_eq!(input_key(&key(Key::Escape), true), Some(SearchEvent::DismissRequested));
    // Home/End stay text-editing keys (`SearchBar.tsx:686-692`).
    assert_eq!(input_key(&key(Key::Home), true), None);
    assert_eq!(input_key(&key(Key::End), true), None);
    // Arrows only move the highlight while the menu is open; Enter and Escape still work.
    assert_eq!(input_key(&key(Key::Down), false), None);
    assert_eq!(input_key(&key(Key::Up), false), None);
    assert_eq!(input_key(&key(Key::Enter), false), Some(SearchEvent::AcceptRequested));
    assert_eq!(input_key(&key(Key::Escape), false), Some(SearchEvent::DismissRequested));
}

#[test]
fn a_tile_press_requests_the_viewer() {
    let mut screen = SearchScreen::new();
    screen.set_state(SearchState::Showing {
        results: showing((1..=3).map(file).collect(), 3, None),
        next_attempt: 2,
    });
    screen.open(102);
    assert_eq!(screen.take_opened(), Some(102));
    assert_eq!(screen.take_opened(), None);
}

#[test]
fn the_grid_pages_only_while_showing_and_at_the_end() {
    let mut screen = SearchScreen::new();
    screen.resized(1170.0);
    let results = showing((1..=8).map(file).collect(), 8, Some(8));
    screen.set_state(SearchState::Showing {
        results: results.clone(),
        next_attempt: 2,
    });
    assert_eq!(screen.row_count(), 2);
    assert!(!screen.request_more_if_at_end(1), "not at the last row");
    assert!(screen.request_more_if_at_end(2));
    assert!(matches!(
        screen.state(),
        SearchState::Showing {
            results: Results {
                phase: ResultsPhase::LoadingMore { .. },
                ..
            },
            ..
        }
    ));
    assert!(matches!(
        screen.take_effects().as_slice(),
        [SearchEffect::FetchResults { offset: 8, .. }]
    ));

    // The dialog over the same body is modal: its scroll must not page the hidden grid.
    let mut screen = SearchScreen::new();
    screen.resized(1170.0);
    screen.set_state(SearchState::Composing {
        input: "x".into(),
        phase: DialogPhase::Empty,
        results: Some(results),
        next_attempt: 2,
    });
    assert!(!screen.request_more_if_at_end(2));
    assert!(screen.take_effects().is_empty());
}

#[test]
fn the_input_buffer_follows_the_machine() {
    let mut screen = SearchScreen::new();
    screen.set_state(SearchState::Composing {
        input: "restored".into(),
        phase: DialogPhase::Empty,
        results: None,
        next_attempt: 2,
    });
    assert_eq!(screen.input_text(), "restored");
    screen.push(SearchEvent::SessionEnded);
    assert!(matches!(screen.state(), SearchState::Idle { next_attempt: 1 }));
    assert!(screen.input_text().is_empty());
}

#[test]
fn previews_are_pruned_when_the_dialog_closes() {
    let mut screen = fixture::search_scene("search-suggestions");
    assert!(screen.thumb_count() > 0, "the scene binds preview thumbs");
    screen.push(SearchEvent::DismissRequested);
    assert!(matches!(screen.state(), SearchState::Idle { .. }));
    assert_eq!(screen.thumb_count(), 0);
}

#[test]
fn memory_counts_match_the_official_plural_and_grouping() {
    assert_eq!(memories(0), "No memories");
    assert_eq!(memories(1), "1 memory");
    assert_eq!(memories(406), "406 memories");
    assert_eq!(memories(10_000), "10,000 memories");
}

#[test]
fn leaving_search_drops_queued_work() {
    let mut screen = SearchScreen::new();
    screen.push(SearchEvent::OpenRequested);
    screen.take_effects();
    screen.push(SearchEvent::InputChanged { text: "ch".into() });
    screen.open(101);
    screen.push(SearchEvent::SessionEnded);
    assert!(screen.take_effects().is_empty(), "no query survives sign-out");
    assert_eq!(screen.take_opened(), None, "no viewer request survives sign-out");

    let mut screen = fixture::search_scene("search-results");
    screen.open(101);
    screen.push(SearchEvent::ExitRequested);
    assert_eq!(screen.take_opened(), None, "leaving search drops the viewer request");

    // A shell reset through `set_state` drops the same queued work.
    let mut screen = SearchScreen::new();
    screen.push(SearchEvent::OpenRequested);
    screen.take_effects();
    screen.push(SearchEvent::InputChanged { text: "ch".into() });
    screen.open(101);
    screen.set_state(SearchState::Idle { next_attempt: 1 });
    assert!(screen.take_effects().is_empty());
    assert_eq!(screen.take_opened(), None);
}

#[test]
fn only_the_latest_suggestion_schedule_stays_queued() {
    let mut screen = SearchScreen::new();
    screen.push(SearchEvent::OpenRequested);
    for text in ["c", "ch", "chr"] {
        screen.push(SearchEvent::InputChanged { text: text.into() });
    }
    let effects = screen.take_effects();
    let schedules: Vec<&SearchEffect> = effects
        .iter()
        .filter(|effect| matches!(effect, SearchEffect::ScheduleSuggestions { .. }))
        .collect();
    assert_eq!(schedules.len(), 1, "one timer slot, one queued schedule");
    assert!(matches!(
        schedules[0],
        SearchEffect::ScheduleSuggestions { text, .. } if text == "chr"
    ));
    assert!(effects.contains(&SearchEffect::FocusInput), "other effects stay queued");
}

#[test]
fn a_shrunk_page_never_slices_past_the_end() {
    let mut screen = SearchScreen::new();
    screen.resized(1170.0);
    screen.set_state(SearchState::Showing {
        results: showing((1..=3).map(file).collect(), 3, None),
        next_attempt: 2,
    });
    let range = screen.row_range(10);
    assert_eq!(range, 3..3);
    assert_eq!(&screen.files()[range], &[]);
}

#[test]
fn visible_thumbs_survive_the_byte_cap() {
    let mut screen = SearchScreen::new();
    screen.resized(1170.0);
    screen.set_state(SearchState::Showing {
        results: showing((1..=6).map(file).collect(), 6, None),
        next_attempt: 2,
    });
    let pixels = || {
        let pixels = Pixels::new();
        pixels.set(1450, 1450, vec![0u8; 1450 * 1450 * 4]);
        pixels
    };
    // A ring thumb goes first; the six on-screen tiles then exceed ACTIVE_BYTES together.
    screen.set_thumb(99, pixels());
    screen.set_visible_rows(0..1);
    for id in 1..=6 {
        screen.set_thumb(id, pixels());
    }
    assert_eq!(screen.thumb_count(), 6);
    assert!(screen.thumb(99).is_none(), "the off-screen ring thumb is evicted");
    assert!(
        (1..=6).all(|id| screen.thumb(id).is_some()),
        "every on-screen thumb stays"
    );
    assert!(
        screen.thumb_bytes() > ente_media::ACTIVE_BYTES,
        "the visible set scales the cap"
    );
}

// ---------------------------------------------------------------------------
// Keyboard reveal: the highlighted suggestion stays inside the 320 pt list, driven through
// the real view in a headless Rune runtime.
// ---------------------------------------------------------------------------

/// Eight rows in the 320 pt menu: five fit, so rows six through eight start below the fold.
fn eight_suggestions() -> Vec<SearchSuggestion> {
    (0..8u64)
        .map(|i| SearchSuggestion {
            matches: SearchMatch::Text(format!("query-{i}")),
            label: format!("Query {i}"),
            count: 10 + i,
            previews: Vec::new(),
        })
        .collect()
}

fn long_suggestion_screen() -> SearchScreen {
    let mut screen = SearchScreen::new();
    screen.set_state(SearchState::Composing {
        input: "query".into(),
        phase: DialogPhase::Ready {
            attempt: 1,
            suggestions: eight_suggestions(),
            selected: None,
            truncated: false,
        },
        results: None,
        next_attempt: 2,
    });
    screen.resized(1170.0);
    screen
}

fn search_test_view(s: &SearchScreen, cx: &mut rune::Cx<SearchScreen>) -> rune::El {
    let p = Palette::for_dark(cx.system_dark());
    crate::view::search_view(s, &p, |s: &SearchScreen| s, |s: &mut SearchScreen| s)
}

fn search_runtime() -> rune::Runtime<SearchScreen> {
    ente_ui::fonts::register();
    let size = (1170.0, 710.0);
    let spec = AppSpec::new(
        "Search suggestion reveal",
        size,
        long_suggestion_screen,
        search_test_view,
    );
    let mut rt = App::new(spec).headless_runtime(size, Env::new(true, 1.0));
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    rt.update(|_, tx| tx.focus("search-input", true));
    rt.frame(1.0 / 60.0);
    rt
}

fn element_rect(rt: &rune::Runtime<SearchScreen>, key: &str) -> [f32; 4] {
    rt.elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("{key} mounted"))
        .rect
}

fn selected(rt: &rune::Runtime<SearchScreen>) -> Option<usize> {
    match rt.state.state() {
        SearchState::Composing {
            phase: DialogPhase::Ready { selected, .. },
            ..
        } => *selected,
        _ => None,
    }
}

fn fully_inside(row: [f32; 4], viewport: [f32; 4]) -> bool {
    row[1] >= viewport[1] - 0.5 && row[1] + row[3] <= viewport[1] + viewport[3] + 0.5
}

#[test]
fn keyboard_selection_scrolls_the_highlight_into_view() {
    let mut rt = search_runtime();
    for _ in 0..8 {
        rt.key(KeyEvent::from(Key::Down));
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(selected(&rt), Some(7), "eight Downs select the eighth row");
    let list = element_rect(&rt, "search-suggestions");
    let row = element_rect(&rt, "search-suggestion-7");
    assert!(
        fully_inside(row, list),
        "row 7 {row:?} must show fully inside the list {list:?}"
    );

    // Back up to the first row: the minimal reveal returns the list to offset zero.
    for _ in 0..7 {
        rt.key(KeyEvent::from(Key::Up));
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(selected(&rt), Some(0));
    let row = element_rect(&rt, "search-suggestion-0");
    assert!(
        (row[1] - list[1]).abs() < 0.5,
        "row 0 {row:?} returns to the top of the list {list:?}"
    );
}

// ---------------------------------------------------------------------------
// PNG dump harness: one headless `--snap` run per scene, dark and light, for manual review.
// Ignored by default; run with
// `cargo test -p ente-feature-search -- --ignored dump_scene_pngs`.
// ---------------------------------------------------------------------------

static NEXT_DUMP: std::sync::Mutex<Option<&'static str>> = std::sync::Mutex::new(None);

struct DumpHarness {
    screen: SearchScreen,
}

fn dump_init() -> DumpHarness {
    let name = NEXT_DUMP
        .lock()
        .ok()
        .and_then(|mut slot| slot.take())
        .unwrap_or("search-empty");
    DumpHarness {
        screen: fixture::search_scene(name),
    }
}

fn dump_view(h: &DumpHarness, cx: &mut rune::Cx<DumpHarness>) -> rune::El {
    let p = ente_ui::tokens::Palette::for_dark(cx.system_dark());
    crate::view::search_view(
        &h.screen,
        &p,
        |h: &DumpHarness| &h.screen,
        |h: &mut DumpHarness| &mut h.screen,
    )
}

fn dump(name: &'static str, theme: Option<&'static str>, out: &std::path::Path) {
    if let Ok(mut slot) = NEXT_DUMP.lock() {
        *slot = Some(name);
    }
    let spec = rune::AppSpec::new("Search scenes", ente_ui::tokens::space::WINDOW, dump_init, dump_view);
    let mut args = vec![
        "dump".to_owned(),
        "--snap".to_owned(),
        out.to_string_lossy().into_owned(),
    ];
    if let Some(theme) = theme {
        args.push("--theme".to_owned());
        args.push(theme.to_owned());
    }
    rune::tooling::headless(rune::App::new(spec), rune::tooling::Args::parse_from(args));
    assert!(out.exists(), "snap wrote {out:?}");
}

#[test]
#[ignore = "renders search scene PNGs under /tmp/ente-search-scenes for manual review"]
fn dump_scene_pngs() {
    let dir = std::path::PathBuf::from("/tmp/ente-search-scenes");
    let _ = std::fs::create_dir_all(&dir);
    for &name in fixture::SCENES {
        dump(name, None, &dir.join(format!("{name}.png")));
        dump(name, Some("light"), &dir.join(format!("{name}-light.png")));
    }
}
