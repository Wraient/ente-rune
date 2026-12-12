//! Link pins for slice S3 wiring: open/refusal, the one-slot timer, section sync,
//! sync-refresh, and drive-to-silence without an engine (fixture state only, no
//! credentials; the live owner/ticket routing is pinned by the mock journey in
//! `mock_search_tests`).

use super::{
    drain, fire_due_timer, is_open_chord, on_sync_done, open, overlay_wanted, refuse_live, scenes, sync_section,
};
use crate::{Section, State};
use ente_feature_search::{DialogPhase, ResultsPhase, SearchEvent, SearchState};

fn failed_attempt(s: &State) -> Option<u64> {
    match s.search.screen.state() {
        SearchState::Composing {
            phase: DialogPhase::Failed { attempt },
            ..
        } => Some(*attempt),
        _ => None,
    }
}

fn searching_attempt(s: &State) -> Option<u64> {
    match s.search.screen.state() {
        SearchState::Composing {
            phase: DialogPhase::Searching { attempt },
            ..
        } => Some(*attempt),
        _ => None,
    }
}

/// Official (`SearchBar.tsx:152-191`, `keepMounted`): opening layers the dialog over
/// the current page; the section (and the user's place in it) changes only when a
/// result body is accepted. Dismissing returns to exactly where they were.
#[test]
fn open_layers_the_dialog_over_the_current_section() {
    let mut s = State::default();
    assert!(open(&mut s));
    assert_eq!(s.section, Section::Photos, "open must not replace the current page");
    assert!(matches!(
        s.search.screen.state(),
        SearchState::Composing {
            phase: DialogPhase::Empty,
            ..
        }
    ));
    assert!(overlay_wanted(&s), "dialog layers over Photos while composing");
    assert!(!sync_section(&mut s), "no section sync while the dialog is up");
    assert_eq!(s.section, Section::Photos);
    s.search.screen.push(SearchEvent::DismissRequested);
    assert!(matches!(s.search.screen.state(), SearchState::Idle { .. }));
    assert!(!overlay_wanted(&s), "dismissed dialog no longer layers");
    assert_eq!(s.section, Section::Photos, "dismiss returns to exactly where they were");
}

/// Accepting a suggestion (here staged as the fixture's showing results) switches
/// the body to Search; overlay stops (the card draws the dialog over the grid).
#[test]
fn accepted_results_replace_the_section_body() {
    let mut s = State::default();
    s.search.screen = ente_feature_search::fixture::search_scene("search-results");
    assert!(!overlay_wanted(&s), "a showing body is not an overlay");
    assert!(sync_section(&mut s), "showing body claims the content card");
    assert_eq!(s.section, Section::Search);
    assert!(!sync_section(&mut s), "section sync settled in the Search body");
}

#[test]
fn open_is_refused_while_settings_is_open() {
    let mut s = State {
        section: Section::Settings,
        ..State::default()
    };
    assert!(!open(&mut s), "SearchBar.tsx:98-110: no dialog over Settings");
    assert_eq!(s.section, Section::Settings);
    assert!(matches!(s.search.screen.state(), SearchState::Idle { .. }));
}

#[test]
fn open_chord_is_primary_modifier_plus_k() {
    let key = |key: rune::Key, cmd: bool| rune::KeyEvent {
        key,
        mods: rune::Mods {
            cmd,
            ..rune::Mods::default()
        },
    };
    assert!(is_open_chord(&key(rune::Key::Command('k'), true)));
    assert!(is_open_chord(&key(rune::Key::Text("K".into()), true)));
    assert!(
        !is_open_chord(&key(rune::Key::Text("k".into()), false)),
        "plain k types"
    );
    assert!(!is_open_chord(&key(rune::Key::Command('x'), true)));
    assert!(!is_open_chord(&key(rune::Key::Enter, true)));
}

#[test]
fn newer_typing_replaces_the_armed_timer_and_only_it_fires() {
    let mut s = State::default();
    assert!(open(&mut s));
    drain(&mut s, 0.0, None); // consume the open FocusInput effect
    s.search.screen.push(SearchEvent::InputChanged { text: "beach".into() });
    assert!(!drain(&mut s, 0.0, None));
    let first = searching_attempt(&s).expect("searching after first input");
    assert_eq!(s.search.link.timer.as_ref().map(|slot| slot.attempt), Some(first));

    s.search.screen.push(SearchEvent::InputChanged {
        text: "beach day".into(),
    });
    assert!(!drain(&mut s, 0.1, None));
    let second = searching_attempt(&s).expect("searching after second input");
    assert!(second > first);
    assert_eq!(
        s.search
            .link
            .timer
            .as_ref()
            .map(|slot| (slot.attempt, slot.text.as_str())),
        Some((second, "beach day")),
        "the one slot holds the newest schedule only"
    );

    assert!(!fire_due_timer(&mut s, 0.2), "not due yet (armed at 0.1 + 0.25)");
    // Due: no engine linked, so the send is refused and the live (newest) attempt
    // is answered Failed; the replaced attempt is never answered.
    assert!(fire_due_timer(&mut s, 0.36));
    assert!(s.search.link.timer.is_none());
    assert_eq!(failed_attempt(&s), Some(second));
}

#[test]
fn refuse_live_fails_the_searching_attempt() {
    let mut s = State::default();
    assert!(open(&mut s));
    s.search.screen.push(SearchEvent::InputChanged { text: "beach".into() });
    let attempt = searching_attempt(&s).expect("searching");
    refuse_live(&mut s);
    assert_eq!(failed_attempt(&s), Some(attempt));
}

#[test]
fn leaving_to_another_destination_drops_search() {
    let mut s = State::default();
    // Accept a result body first (section becomes Search), then leave it.
    s.search.screen = ente_feature_search::fixture::search_scene("search-results");
    assert!(sync_section(&mut s));
    assert_eq!(s.section, Section::Search);
    s.section = Section::Albums;
    assert!(sync_section(&mut s));
    assert!(matches!(s.search.screen.state(), SearchState::Idle { .. }));
    assert_eq!(s.section, Section::Albums);
    assert!(!sync_section(&mut s), "section sync is settled now");
}

#[test]
fn sync_done_refreshes_a_showing_result_body() {
    let mut s = State::default();
    assert!(!on_sync_done(&mut s, 0.0, None), "no results: sync does nothing");
    s.section = Section::Search;
    s.search.screen = ente_feature_search::fixture::search_scene("search-results");
    assert!(matches!(
        s.search.screen.results().map(|r| r.phase),
        Some(ResultsPhase::Ready { .. })
    ));
    // Refresh reloads page one; with no engine the send is refused at once and the
    // body lands Failed instead of staying Ready on a stale offset.
    assert!(on_sync_done(&mut s, 0.0, None));
    assert!(matches!(
        s.search.screen.results().map(|r| r.phase),
        Some(ResultsPhase::Failed { .. })
    ));
}

#[test]
fn registered_scenes_match_the_fixture_list() {
    let names: Vec<&str> = scenes().iter().map(|(name, _)| *name).collect();
    assert_eq!(names, ente_feature_search::fixture::SCENES.to_vec());
}

#[test]
fn wants_thumbs_follows_previews_and_results() {
    let mut s = State::default();
    assert!(!super::wants_thumbs(&s), "idle search wants no thumbnails");
    s.search.screen = ente_feature_search::fixture::search_scene("search-suggestions");
    assert!(super::wants_thumbs(&s), "suggestion previews want thumbnails");
    let ids = super::thumb_ids(&s);
    assert!(ids.contains(&1) && ids.contains(&14), "preview ids gathered: {ids:?}");
    s.search.screen = ente_feature_search::fixture::search_scene("search-results");
    assert!(super::wants_thumbs(&s), "result files want thumbnails");
}

/// Regression scan (agent-protocols): typing and firing forever without an engine
/// must quiesce — every cycle ends Failed with no timer armed and nothing pending.
#[test]
fn typing_forever_without_an_engine_goes_quiet() {
    let mut s = State::default();
    assert!(open(&mut s));
    let mut now = 0.0;
    for i in 0..1_000 {
        s.search.screen.push(SearchEvent::InputChanged {
            text: format!("query {i}"),
        });
        drain(&mut s, now, None);
        fire_due_timer(&mut s, now + 1.0);
        now += 1.0;
    }
    assert!(matches!(
        s.search.screen.state(),
        SearchState::Composing {
            phase: DialogPhase::Failed { .. },
            ..
        }
    ));
    assert!(s.search.link.timer.is_none(), "no timer left armed");
    assert!(s.search.link.pending.is_empty(), "nothing left owed an answer");
    assert!(s.search.screen.take_effects().is_empty(), "outbox drained");
}
