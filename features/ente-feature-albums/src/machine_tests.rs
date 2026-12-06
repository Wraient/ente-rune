//! Behavioural pins for the albums overview state machine (sections, sort, layout,
//! lifecycle transitions), all against labelled fixtures.
#![forbid(unsafe_code)]

use super::fixture;
use super::machine::*;

pub(crate) fn ready_mixed() -> AlbumsState {
    let mut state = AlbumsState::Loading {
        attempt: 0,
        viewport: None,
        generation: 0,
    };
    let fx = advance(
        &mut state,
        AlbumsEvent::AlbumsLoaded {
            attempt: 0,
            albums: fixture::mixed(),
        },
    );
    assert!(is_rebuild_only(&fx), "a fresh load paints the grid");
    assert!(matches!(state, AlbumsState::Ready(_)), "mixed fixture is displayable");
    state
}

pub(crate) fn mine_ids(state: &AlbumsState) -> Vec<i64> {
    section_ids(state, Section::Mine)
}

pub(crate) fn section_ids(state: &AlbumsState, section: Section) -> Vec<i64> {
    let AlbumsState::Ready(data) = state else {
        panic!("not ready");
    };
    data.sections
        .iter()
        .find(|list| list.section == section)
        .expect("section present")
        .indices
        .iter()
        .map(|index| data.albums[*index].id)
        .collect()
}

pub(crate) fn is_rebuild_only(fx: &[AlbumsEffect]) -> bool {
    fx.len() == 1 && matches!(fx[0], AlbumsEffect::Rebuild)
}

#[test]
fn sections_group_albums_by_kind() {
    let state = ready_mixed();
    assert_eq!(mine_ids(&state), vec![1, 10, 2, 3, 4, 9]);
    assert_eq!(section_ids(&state, Section::SharedByMe), vec![5, 6]);
    assert_eq!(section_ids(&state, Section::SharedWithYou), vec![7, 8]);
}

#[test]
fn default_sort_is_updated_desc_with_favourites_first() {
    let state = ready_mixed();
    assert_eq!(mine_ids(&state), vec![1, 10, 2, 3, 4, 9]);
}

#[test]
fn change_sort_covers_all_orders_and_preserves_priority() {
    // Priorities: Favourites (1) = 8, Pinned (10) = 7, others (2,3,4,9) = 0.
    // Within priority 0:
    //   2: "Camera", id=2, updated=base-1d
    //   3: "Screenshots", id=3, updated=base-2d
    //   4: "Uncategorized", id=4, updated=base-3d
    //   9: "Empty draft", id=9, updated=base-8d
    let mut state = ready_mixed();
    advance(
        &mut state,
        AlbumsEvent::Resized {
            width: 1000.0,
            scale: 1.0,
            narrow: false,
        },
    );

    let fx = advance(&mut state, AlbumsEvent::ChangeSort(SortBy::UpdatedDesc));
    assert!(fx.is_empty(), "selecting the active sort is a no-op");

    for (sort, expected_mine) in [
        (SortBy::NameAsc, vec![1, 10, 2, 9, 3, 4]),
        (SortBy::NameDesc, vec![1, 10, 4, 3, 9, 2]),
        (SortBy::CreatedAsc, vec![1, 10, 2, 3, 4, 9]),
        (SortBy::CreatedDesc, vec![1, 10, 9, 4, 3, 2]),
        (SortBy::UpdatedAsc, vec![1, 10, 9, 4, 3, 2]),
        (SortBy::UpdatedDesc, vec![1, 10, 2, 3, 4, 9]),
    ] {
        let fx = advance(&mut state, AlbumsEvent::ChangeSort(sort));
        assert!(is_rebuild_only(&fx), "sort {sort:?} rebuilds layout rows");
        assert_eq!(mine_ids(&state), expected_mine, "order mismatch for {sort:?}");
    }

    // `layout.rows` must also reflect the new order, not just `sections`.
    advance(&mut state, AlbumsEvent::ChangeSort(SortBy::NameAsc));
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    let LayoutState::Measured(layout) = &data.layout else {
        panic!("measured");
    };
    let AlbumRow::TileRow(first_row) = &layout.rows[1] else {
        panic!("expected tile row after Mine header");
    };
    let row_ids: Vec<i64> = first_row.iter().map(|&idx| data.albums[idx].id).collect();
    assert_eq!(row_ids, vec![1, 10, 2, 9, 3, 4]);
}

#[test]
fn missing_updated_timestamp_sorts_as_zero_and_ties_break_by_id() {
    let mut state = AlbumsState::Loading {
        attempt: 0,
        viewport: None,
        generation: 0,
    };
    let albums = vec![
        AlbumEntry {
            id: 20,
            name: "Alpha".into(),
            file_count: 1,
            cover_file_id: None,
            kind: AlbumKind::Album,
            pinned: false,
            updated_us: None,
        },
        AlbumEntry {
            id: 10,
            name: "alpha".into(),
            file_count: 1,
            cover_file_id: None,
            kind: AlbumKind::Album,
            pinned: false,
            updated_us: Some(0),
        },
        AlbumEntry {
            id: 30,
            name: "Beta".into(),
            file_count: 1,
            cover_file_id: None,
            kind: AlbumKind::Album,
            pinned: false,
            updated_us: Some(50),
        },
    ];
    advance(&mut state, AlbumsEvent::AlbumsLoaded { attempt: 0, albums });
    // UpdatedDesc: 30 (50), then 10 (0) before 20 (None -> 0) by id tie-break.
    assert_eq!(mine_ids(&state), vec![30, 10, 20]);
    // NameAsc: "alpha" (10) and "Alpha" (20) tie case-folded -> id tie-break 10 < 20.
    advance(&mut state, AlbumsEvent::ChangeSort(SortBy::NameAsc));
    assert_eq!(mine_ids(&state), vec![10, 20, 30]);
}

#[test]
fn empty_favourites_and_hidden_load_empty() {
    let mut state = AlbumsState::Loading {
        attempt: 0,
        viewport: None,
        generation: 0,
    };
    let fx = advance(
        &mut state,
        AlbumsEvent::AlbumsLoaded {
            attempt: 0,
            albums: fixture::hidden_only(),
        },
    );
    assert!(is_rebuild_only(&fx), "reaching Empty repaints the screen");
    assert!(matches!(state, AlbumsState::Empty { .. }));
}

#[test]
fn uncategorized_groups_with_mine_and_hidden_has_no_section() {
    let state = ready_mixed();
    assert!(
        mine_ids(&state).contains(&4),
        "Uncategorized stays visible with the owned albums"
    );
    assert_eq!(AlbumKind::Hidden.section(), None);
}

#[test]
fn tile_press_emits_open_album_for_known_ids_only() {
    let mut state = ready_mixed();
    let fx = advance(&mut state, AlbumsEvent::SelectAlbum(5));
    assert_eq!(fx.len(), 1);
    assert!(matches!(fx[0], AlbumsEffect::OpenAlbum(5)));
    let fx = advance(&mut state, AlbumsEvent::SelectAlbum(999));
    assert!(fx.is_empty());
}

#[test]
fn stale_load_answers_change_nothing() {
    let mut state = AlbumsState::Loading {
        attempt: 0,
        viewport: None,
        generation: 0,
    };
    let fx = advance(
        &mut state,
        AlbumsEvent::AlbumsLoaded {
            attempt: 1,
            albums: fixture::mixed(),
        },
    );
    assert!(fx.is_empty());
    assert!(matches!(
        state,
        AlbumsState::Loading {
            attempt: 0,
            viewport: None,
            generation: 0
        }
    ));
    let fx = advance(
        &mut state,
        AlbumsEvent::AlbumsFailed {
            attempt: 1,
            message: "late".into(),
        },
    );
    assert!(fx.is_empty());
    let mut failed = AlbumsState::Failed {
        attempt: 0,
        message: "down".into(),
        viewport: None,
        generation: 0,
    };
    let fx = advance(
        &mut failed,
        AlbumsEvent::AlbumsLoaded {
            attempt: 1,
            albums: fixture::mixed(),
        },
    );
    assert!(fx.is_empty());
    assert!(matches!(failed, AlbumsState::Failed { .. }));
}

#[test]
fn a_load_landing_without_a_fresh_resize_still_lays_out() {
    let mut state = AlbumsState::Loading {
        attempt: 0,
        viewport: None,
        generation: 0,
    };
    advance(
        &mut state,
        AlbumsEvent::Resized {
            width: 1000.0,
            scale: 1.0,
            narrow: false,
        },
    );
    advance(
        &mut state,
        AlbumsEvent::AlbumsLoaded {
            attempt: 0,
            albums: fixture::mixed(),
        },
    );
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    assert!(
        matches!(data.layout, LayoutState::Measured(_)),
        "the stored viewport lays the new list out"
    );
}

#[test]
fn retry_after_failure_loads_with_a_fresh_attempt() {
    let mut state = AlbumsState::Failed {
        attempt: 0,
        message: "down".into(),
        viewport: None,
        generation: 0,
    };
    let fx = advance(&mut state, AlbumsEvent::Retry);
    assert!(is_rebuild_only(&fx));
    assert!(matches!(state, AlbumsState::Loading { attempt: 1, .. }));
    let fx = advance(
        &mut state,
        AlbumsEvent::AlbumsFailed {
            attempt: 0,
            message: "stale".into(),
        },
    );
    assert!(fx.is_empty());
    assert!(matches!(state, AlbumsState::Loading { attempt: 1, .. }));
}

#[test]
fn ready_reload_to_empty_cancels_covers_and_preserves_viewport() {
    let mut state = ready_mixed();
    advance(
        &mut state,
        AlbumsEvent::Resized {
            width: 1000.0,
            scale: 1.0,
            narrow: false,
        },
    );
    advance(&mut state, AlbumsEvent::VisibleRows(0..100));
    let fx = advance(
        &mut state,
        AlbumsEvent::AlbumsLoaded {
            attempt: 1,
            albums: fixture::hidden_only(),
        },
    );
    assert!(fx.iter().any(|e| matches!(e, AlbumsEffect::Rebuild)));
    assert!(fx.iter().any(|e| matches!(e, AlbumsEffect::CancelCovers { .. })));
    assert!(matches!(
        state,
        AlbumsState::Empty {
            attempt: 1,
            viewport: Some(_),
            generation: 2
        }
    ));
}

#[test]
fn tile_size_change_rebuilds_without_a_column_change() {
    let mut state = ready_mixed();
    advance(
        &mut state,
        AlbumsEvent::Resized {
            width: 800.0,
            scale: 1.0,
            narrow: false,
        },
    );
    let fx = advance(
        &mut state,
        AlbumsEvent::Resized {
            width: 600.0,
            scale: 1.0,
            narrow: true,
        },
    );
    assert!(is_rebuild_only(&fx));
}

#[test]
fn transition_table_covers_every_state_event_pair() {
    fn events() -> Vec<AlbumsEvent> {
        vec![
            AlbumsEvent::AlbumsLoaded {
                attempt: 0,
                albums: fixture::mixed(),
            },
            AlbumsEvent::AlbumsFailed {
                attempt: 0,
                message: "x".into(),
            },
            AlbumsEvent::Retry,
            AlbumsEvent::SelectAlbum(1),
            AlbumsEvent::ChangeSort(SortBy::NameAsc),
            AlbumsEvent::Resized {
                width: 1000.0,
                scale: 1.0,
                narrow: false,
            },
            AlbumsEvent::VisibleRows(0..3),
            AlbumsEvent::CoverDecoded {
                id: 1,
                generation: 0,
                token: 0,
                result: Err(ente_media::DecodeError::TooLarge),
            },
            AlbumsEvent::CoverDropped {
                id: 1,
                generation: 0,
                token: 0,
                reason: ente_media::DropReason::Stale,
            },
        ]
    }
    for initial in ["loading", "ready", "empty", "failed"] {
        for event in events() {
            let mut state = match initial {
                "loading" => AlbumsState::Loading {
                    attempt: 0,
                    viewport: None,
                    generation: 0,
                },
                "ready" => ready_mixed(),
                "empty" => AlbumsState::Empty {
                    attempt: 0,
                    viewport: None,
                    generation: 0,
                },
                _ => AlbumsState::Failed {
                    attempt: 0,
                    message: "down".into(),
                    viewport: None,
                    generation: 0,
                },
            };
            let _ = advance(&mut state, event);
        }
    }
}
