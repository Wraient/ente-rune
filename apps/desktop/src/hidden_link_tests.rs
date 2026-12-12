//! Link-machine pins for the Hidden shell wiring (slice H3, review Majors
//! 1 and 3): stale load attempts, prompt settle, gate-locked syncs.

use super::*;
use crate::hidden_load::{HiddenLoadState, OverviewPending, begin_overview, on_albums_page, on_hidden_page};
use ente_sync::{AlbumList, AlbumSort, AlbumSummary, CollectionKind, Share};
use std::sync::Arc;

fn test_state() -> State {
    State::new(
        ente_feature_gallery::Gallery::fixture(3),
        crate::report::Report::Off,
        ente_feature_gallery::calendar_clock::MidnightState::Fixed,
        Arc::new(|| jiff::Timestamp::UNIX_EPOCH),
        crate::boot::EngineConfig::Fixture,
    )
}

fn file(id: i64) -> ente_store::File {
    ente_store::File {
        id,
        owner_id: 77,
        title: format!("photo {id}"),
        creation_time: 1_700_000_000_000_000,
        kind: "image".to_owned(),
        width: None,
        height: None,
        visibility: "visible".to_owned(),
    }
}

fn hidden_summary(id: i64) -> AlbumSummary {
    AlbumSummary {
        id,
        kind: CollectionKind::Album,
        name: "Hidden".to_owned(),
        owner_id: 77,
        share: Share::Owned,
        file_count: 1,
        cover: None,
        latest_file: None,
        updation_time: 0,
        archived: false,
        pinned: false,
        sharee_pinned: false,
        asc: true,
        sort_by: AlbumSort::Date,
    }
}

fn album_list(albums: Vec<AlbumSummary>) -> QueryAnswer {
    QueryAnswer::Albums(AlbumList {
        albums,
        pseudo: Vec::new(),
        next_offset: None,
    })
}

/// Restarting a load bumps its attempt: answers stamped with the retired
/// attempt are dropped without touching the live load, and the live
/// attempt's pages still finish the overview.
#[test]
fn stale_attempt_answers_are_dropped_after_restart() {
    let mut s = test_state();
    s.section = Section::Hidden;
    let first = begin_overview(&mut s);
    assert!(on_albums_page(
        &mut s,
        first,
        0,
        Ok(album_list(vec![hidden_summary(43)]))
    ));
    // A sync (or Back) restarts the load mid-flight.
    let second = begin_overview(&mut s);
    assert_ne!(first, second);
    // The retired load's files page lands late: dropped, load untouched.
    assert!(!on_hidden_page(&mut s, first, 0, Ok(QueryAnswer::Files(vec![file(7)]))));
    assert!(matches!(
        s.hidden_link.load,
        HiddenLoadState::Overview {
            attempt,
            pending: OverviewPending::Both,
            ..
        } if attempt == second
    ));
    assert!(matches!(s.hidden.body, HiddenBody::Loading));
    // The live attempt's pages finish the overview.
    assert!(on_hidden_page(&mut s, second, 0, Ok(QueryAnswer::Files(vec![file(7)]))));
    assert!(on_albums_page(
        &mut s,
        second,
        0,
        Ok(album_list(vec![hidden_summary(43)]))
    ));
    match &s.hidden.body {
        HiddenBody::Overview { items, albums, .. } => {
            assert_eq!(items.len(), 1);
            assert_eq!(albums.len(), 1);
        }
        other => panic!("expected overview body, got {other:?}"),
    }
    assert!(matches!(s.hidden_link.load, HiddenLoadState::Idle));
}

/// Cancelling the prompt returns to the section and body it interrupted.
#[test]
fn prompt_cancel_settles_back_to_return_section_and_body() {
    let mut s = test_state();
    s.hidden.set_body(HiddenBody::Overview {
        items: Vec::new(),
        total: 0,
        albums: Vec::new(),
    });
    assert!(go_to_hidden(&mut s));
    assert!(matches!(s.hidden.gate, HiddenGateState::Prompting { .. }));
    assert_eq!(s.section, Section::Hidden);
    assert!(matches!(s.hidden.body, HiddenBody::Loading));
    s.hidden.dismiss_reauth();
    assert!(matches!(s.hidden.gate, HiddenGateState::Locked { .. }));
    assert!(settle_prompt(&mut s));
    assert_eq!(s.section, Section::Photos);
    assert!(matches!(s.hidden.body, HiddenBody::Overview { .. }));
    assert!(!settle_prompt(&mut s), "settle is one-shot");
}

/// A sync while the gate is locked or prompting starts no load.
#[test]
fn sync_never_loads_behind_the_gate() {
    let mut s = test_state();
    s.section = Section::Hidden;
    let attempt = begin_overview(&mut s);
    assert!(!on_sync_done(&mut s), "Locked gate loads nothing");
    assert!(matches!(
        s.hidden_link.load,
        HiddenLoadState::Overview { attempt: live, .. } if live == attempt
    ));
    assert!(go_to_hidden(&mut s));
    assert!(matches!(s.hidden.gate, HiddenGateState::Prompting { .. }));
    assert!(!on_sync_done(&mut s), "Prompting gate loads nothing");
}

fn album(id: i64) -> HiddenAlbum {
    HiddenAlbum {
        id,
        name: "Hidden album".to_owned(),
        file_count: 1,
        cover: None,
        owner_id: 77,
    }
}

/// A sync refreshes the album a load is in flight for (not the overview the
/// loading body would suggest), and a failed album load keeps its album so
/// the next sync retries it.
#[test]
fn sync_target_tracks_in_flight_and_failed_album() {
    use crate::hidden_load::{begin_album, fail_load, sync_target};
    let mut s = test_state();
    begin_album(&mut s, album(42));
    assert_eq!(sync_target(&s), Some(album(42)), "in-flight album load");
    fail_load(&mut s);
    assert_eq!(s.hidden_link.failed_album, Some(album(42)));
    assert_eq!(sync_target(&s), Some(album(42)), "failed album retries itself");
    begin_overview(&mut s);
    assert_eq!(s.hidden_link.failed_album, None);
    assert_eq!(sync_target(&s), None);
}

/// One failed source resolution aborts the whole hide (no subset is sent)
/// and returns the resolver to Idle with the selection untouched.
#[test]
fn details_failure_aborts_whole_hide() {
    let gallery_file = |id| ente_feature_gallery::selection::SelectionFile { id, owner_id: 77 };
    let mut s = test_state();
    s.hidden_link.hide = HideResolve::Resolving {
        queue: std::collections::VecDeque::from([gallery_file(102)]),
        resolved: vec![ente_feature_hidden::SelectionFile {
            id: 103,
            owner_id: 77,
            collection_id: 42,
        }],
        in_flight: Some(QueryTicket {
            generation: 0,
            attempt: 1,
        }),
    };
    assert!(on_details(&mut s, gallery_file(102), &Err(QueryFailure::Store)));
    assert!(matches!(s.hidden_link.hide, HideResolve::Idle));
}

/// A page that busts the load's entry budget is truncated at admission and
/// the load finishes with the retained prefix, usable, instead of growing
/// without bound.
#[test]
fn load_cap_finishes_with_retained_prefix() {
    use crate::hidden_load::{MAX_LOAD_ENTRIES, begin_overview, on_hidden_page};
    let mut s = test_state();
    let attempt = begin_overview(&mut s);
    let page: Vec<_> = (0..(MAX_LOAD_ENTRIES + 5) as i64).map(file).collect();
    assert!(on_hidden_page(&mut s, attempt, 0, Ok(QueryAnswer::Files(page))));
    match &s.hidden.body {
        HiddenBody::Overview { items, .. } => assert_eq!(items.len(), MAX_LOAD_ENTRIES),
        other => panic!("expected capped overview, got {other:?}"),
    }
    assert!(matches!(s.hidden_link.load, HiddenLoadState::Idle));
}
