//! Offline search scenes: fixture states enter through the real machine
//! ([`SearchScreen::dispatch`]); no workers, files, network or credentials. Thumbnails are
//! synthetic pixels by file id (`ente_media::synthetic`). S3 registers [`SCENES`] as `--scene`
//! names; this crate's ignored `dump_scene_pngs` renders them light and dark for review.
//!
//! The scenes mirror the official surfaces at rev `82415edd`: the open dialog with no menu
//! (`SearchBar.tsx:353`), suggestions with the footer hint (`:460-479,763-868`), the result
//! grid headed `Search results` (`components/gallery/index.tsx:57-100`), the album empty state
//! when nothing matches (`FileList.tsx:373-383`), and a failed suggestion query (the app's
//! `Couldn't …` + `Try again` pattern; official has no local failure surface).

#![forbid(unsafe_code)]

use ente_media::synthetic;
use ente_store::File as StoreFile;
use ente_sync::{FileType, QueryFailure, SearchDate, SearchMatch, SearchResults, SearchSuggestion, SearchSuggestions};
use rune::Pixels;

use crate::machine::{Results, ResultsPhase, SearchEffect, SearchEvent, SearchState};
use crate::screen::SearchScreen;

/// The named headless scenes S3 registers, each rendered light and dark.
pub const SCENES: &[&str] = &[
    "search-empty",
    "search-suggestions",
    "search-results",
    "search-results-empty",
    "search-failed",
];

fn file(id: i64, kind: &str) -> StoreFile {
    StoreFile {
        id,
        owner_id: 7,
        title: format!("photo-{id}.jpg"),
        creation_time: 1_700_000_000_000_000 - id * 1_000_000,
        kind: kind.into(),
        width: Some(4000),
        height: Some(3000),
        visibility: "visible".into(),
    }
}

fn suggestion(matches: SearchMatch, label: &str, count: u64, previews: &[i64]) -> SearchSuggestion {
    SearchSuggestion {
        matches,
        label: label.into(),
        count,
        previews: previews.iter().map(|id| file(*id, "image")).collect(),
    }
}

/// The typed "ch" suggestions in the engine's official order: file type, date, album, text
/// (`worker.ts:123-136`).
fn suggestions() -> Vec<SearchSuggestion> {
    vec![
        suggestion(SearchMatch::Kind(FileType::Image), "Image", 128, &[1, 2, 3]),
        suggestion(SearchMatch::Kind(FileType::Video), "Video", 7, &[4, 5]),
        suggestion(
            SearchMatch::Date(SearchDate {
                year: None,
                month: Some(12),
                day: Some(25),
            }),
            "Christmas",
            42,
            &[6, 7, 8],
        ),
        suggestion(
            SearchMatch::Album {
                id: 31,
                name: "Iceland".into(),
            },
            "Iceland",
            31,
            &[9, 10, 11],
        ),
        suggestion(SearchMatch::Text("ch".into()), "ch", 12, &[12, 13, 14]),
    ]
}

fn thumb_pixels(id: i64) -> Pixels {
    let rgb = synthetic::rgb(id as u64);
    let mut rgba = Vec::with_capacity(rgb.len() / 3 * 4);
    let (cells, _) = rgb.as_chunks::<3>();
    for [r, g, b] in cells {
        rgba.extend_from_slice(&[*r, *g, *b, 255]);
    }
    let out = Pixels::new();
    out.set(synthetic::SIDE, synthetic::SIDE, rgba);
    out
}

fn bind_thumbs(screen: &mut SearchScreen) {
    // Every preview id the scenes use plus the result grid's files.
    for id in (1..=14).chain(101..=112) {
        screen.set_thumb(id, thumb_pixels(id));
    }
}

fn attempted(screen: &mut SearchScreen) -> u64 {
    match screen.take_effects().as_slice() {
        [SearchEffect::ScheduleSuggestions { attempt, .. }] => *attempt,
        other => panic!("expected one suggestions schedule, got {other:?}"),
    }
}

/// A dialog over "ch" with the fixture suggestions answered.
fn suggestions_screen() -> SearchScreen {
    let mut screen = SearchScreen::new();
    screen.push(SearchEvent::OpenRequested);
    screen.take_effects();
    screen.push(SearchEvent::InputChanged { text: "ch".into() });
    let attempt = attempted(&mut screen);
    screen.push(SearchEvent::SuggestionsAnswered {
        attempt,
        result: Ok(SearchSuggestions {
            suggestions: suggestions(),
            truncated: false,
        }),
    });
    screen
}

fn showing(query: SearchMatch, label: &str, files: Vec<StoreFile>, total: u64, next_offset: Option<usize>) -> Results {
    Results {
        query,
        label: label.into(),
        page: SearchResults {
            files,
            total,
            next_offset,
        },
        phase: ResultsPhase::Ready { attempt: 1 },
    }
}

/// The named search scene.
pub fn search_scene(name: &str) -> SearchScreen {
    let mut screen = match name {
        "search-empty" => {
            let mut screen = SearchScreen::new();
            screen.push(SearchEvent::OpenRequested);
            screen.take_effects();
            screen
        }
        "search-suggestions" => {
            let mut screen = suggestions_screen();
            // A hover, not an arrow: the fixture shows the row highlight the mouse produces.
            screen.push(SearchEvent::SuggestionHovered { index: 2 });
            screen.take_effects();
            screen
        }
        "search-results" => {
            let mut screen = SearchScreen::new();
            let files = (101..=112)
                .map(|id| match id % 3 {
                    0 => file(id, "video"),
                    1 => file(id, "livephoto"),
                    _ => file(id, "image"),
                })
                .collect();
            screen.set_state(SearchState::Showing {
                results: showing(
                    SearchMatch::Date(SearchDate {
                        year: None,
                        month: Some(12),
                        day: Some(25),
                    }),
                    "Christmas",
                    files,
                    42,
                    Some(12),
                ),
                next_attempt: 2,
            });
            screen
        }
        "search-results-empty" => {
            let mut screen = SearchScreen::new();
            screen.set_state(SearchState::Showing {
                results: showing(
                    SearchMatch::Date(SearchDate {
                        year: None,
                        month: Some(12),
                        day: Some(25),
                    }),
                    "Christmas",
                    Vec::new(),
                    0,
                    None,
                ),
                next_attempt: 2,
            });
            screen
        }
        "search-failed" => {
            let mut screen = SearchScreen::new();
            screen.push(SearchEvent::OpenRequested);
            screen.take_effects();
            screen.push(SearchEvent::InputChanged { text: "sunset".into() });
            let attempt = attempted(&mut screen);
            screen.push(SearchEvent::SuggestionsAnswered {
                attempt,
                result: Err(QueryFailure::Store),
            });
            screen.take_effects();
            screen
        }
        other => panic!("unknown search scene {other:?}"),
    };
    screen.resized(1170.0);
    bind_thumbs(&mut screen);
    screen
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::DialogPhase;

    #[test]
    fn every_scene_is_listed_once() {
        let mut names = std::collections::HashSet::new();
        for name in SCENES {
            assert!(names.insert(*name), "duplicate scene {name}");
            let _ = search_scene(name);
        }
        assert_eq!(names.len(), SCENES.len());
    }

    #[test]
    fn scenes_reach_their_named_state() {
        assert!(matches!(
            search_scene("search-empty").state(),
            SearchState::Composing {
                phase: DialogPhase::Empty,
                ..
            }
        ));
        let suggestions = search_scene("search-suggestions");
        assert!(matches!(
            suggestions.state(),
            SearchState::Composing {
                phase: DialogPhase::Ready { selected: Some(2), .. },
                ..
            }
        ));
        assert!(matches!(
            search_scene("search-results").state(),
            SearchState::Showing { .. }
        ));
        assert!(matches!(
            search_scene("search-results-empty").state(),
            SearchState::Showing { .. }
        ));
        assert!(matches!(
            search_scene("search-failed").state(),
            SearchState::Composing {
                phase: DialogPhase::Failed { .. },
                ..
            }
        ));
    }
}
