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
        sort_by: SortBy::DEFAULT,
        visible: None,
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
    // Electron's "ente" group keeps shared albums in both directions: `matchesAlbumFilter`
    // excludes only system, uncategorized, quickLink, archived and empty favourites
    // (`web/apps/photos/src/utils/album-filters.ts:38-44` at ente 82415edd), so shares
    // also appear in their own groups.
    let state = ready_mixed();
    assert_eq!(mine_ids(&state), vec![1, 10, 2, 3, 4, 5, 6, 7, 8, 9]);
    assert_eq!(section_ids(&state, Section::SharedByMe), vec![5, 6]);
    assert_eq!(section_ids(&state, Section::SharedWithYou), vec![7, 8]);
}

#[test]
fn default_sort_is_updated_desc_with_favourites_first() {
    let state = ready_mixed();
    assert_eq!(mine_ids(&state), vec![1, 10, 2, 3, 4, 5, 6, 7, 8, 9]);
}

#[test]
fn change_sort_covers_all_orders_and_preserves_priority() {
    // Give each priority-0 album distinct creation id, name, and non-monotonic updated_us
    // so every single one of the six `SortBy` orders yields a unique id sequence:
    //   1: Favorites (priority 8)
    //  10: Pinned    (priority 7)
    //   2: "Delta",  id=2, updated=300
    //   3: "Alpha",  id=3, updated=100
    //   4: "Charlie",id=4, updated=400
    //   5: "Bravo",  id=5, updated=200
    let albums = vec![
        AlbumEntry {
            id: 1,
            name: "Favorites".into(),
            file_count: 5,
            cover_file_id: None,
            kind: AlbumKind::Favourites,
            pinned: false,
            updated_us: Some(10),
        },
        AlbumEntry {
            id: 10,
            name: "Pinned".into(),
            file_count: 3,
            cover_file_id: None,
            kind: AlbumKind::Album,
            pinned: true,
            updated_us: Some(20),
        },
        AlbumEntry {
            id: 2,
            name: "Delta".into(),
            file_count: 1,
            cover_file_id: None,
            kind: AlbumKind::Album,
            pinned: false,
            updated_us: Some(300),
        },
        AlbumEntry {
            id: 3,
            name: "Alpha".into(),
            file_count: 1,
            cover_file_id: None,
            kind: AlbumKind::Album,
            pinned: false,
            updated_us: Some(100),
        },
        AlbumEntry {
            id: 4,
            name: "Charlie".into(),
            file_count: 1,
            cover_file_id: None,
            kind: AlbumKind::Album,
            pinned: false,
            updated_us: Some(400),
        },
        AlbumEntry {
            id: 5,
            name: "Bravo".into(),
            file_count: 1,
            cover_file_id: None,
            kind: AlbumKind::Album,
            pinned: false,
            updated_us: Some(200),
        },
    ];
    let mut state = AlbumsState::Loading {
        attempt: 0,
        viewport: None,
        generation: 0,
        sort_by: SortBy::DEFAULT,
        visible: None,
    };
    advance(&mut state, AlbumsEvent::AlbumsLoaded { attempt: 0, albums });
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
        (SortBy::NameAsc, vec![1, 10, 3, 5, 4, 2]),
        (SortBy::NameDesc, vec![1, 10, 2, 4, 5, 3]),
        (SortBy::CreatedAsc, vec![1, 10, 2, 3, 4, 5]),
        (SortBy::CreatedDesc, vec![1, 10, 5, 4, 3, 2]),
        (SortBy::UpdatedAsc, vec![1, 10, 3, 5, 2, 4]),
        (SortBy::UpdatedDesc, vec![1, 10, 4, 2, 5, 3]),
    ] {
        let fx = advance(&mut state, AlbumsEvent::ChangeSort(sort));
        assert!(is_rebuild_only(&fx), "sort {sort:?} rebuilds layout rows");
        assert_eq!(mine_ids(&state), expected_mine, "order mismatch for {sort:?}");
    }
}

#[test]
fn change_sort_rebuilds_layout_row_indices() {
    // Albums sort in place, so stale row indices would name other albums: under NameDesc the
    // "Shared with you" row's old indices [7, 8] now hold ids [2, 7], not [8, 7].
    let mut state = ready_mixed();
    advance(
        &mut state,
        AlbumsEvent::Resized {
            width: 1000.0,
            scale: 1.0,
            narrow: false,
        },
    );
    advance(&mut state, AlbumsEvent::ChangeSort(SortBy::NameDesc));
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    let LayoutState::Measured(layout) = &data.layout else {
        panic!("measured");
    };
    let header = layout
        .rows
        .iter()
        .position(|row| matches!(row, AlbumRow::SectionHeader(Section::SharedWithYou)))
        .expect("shared-with-you header");
    let AlbumRow::TileRow(row) = &layout.rows[header + 1] else {
        panic!("expected tile row after the header");
    };
    let row_ids: Vec<i64> = row.iter().map(|&idx| data.albums[idx].id).collect();
    assert_eq!(row_ids, vec![8, 7]);
}

#[test]
fn missing_updated_timestamp_sorts_as_zero_and_ties_break_by_id() {
    let mut state = AlbumsState::Loading {
        attempt: 0,
        viewport: None,
        generation: 0,
        sort_by: SortBy::DEFAULT,
        visible: None,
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
        sort_by: SortBy::DEFAULT,
        visible: None,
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
    assert!(AlbumKind::Hidden.sections().is_empty());
}

#[test]
fn tile_press_emits_open_album_for_visible_overview_ids_only() {
    let mut state = ready_mixed();
    let fx = advance(&mut state, AlbumsEvent::SelectAlbum(5));
    assert_eq!(fx.len(), 1);
    assert!(matches!(fx[0], AlbumsEffect::OpenAlbum(5)));
    let fx = advance(&mut state, AlbumsEvent::SelectAlbum(999));
    assert!(fx.is_empty());

    // Hidden collections and empty Favourites stay in `data.albums` but have no tile in
    // `sections`; pressing their id must be ignored while visible albums still open.
    let mut albums = fixture::mixed();
    albums.push(AlbumEntry {
        id: 77,
        name: "Secret".into(),
        file_count: 5,
        cover_file_id: None,
        kind: AlbumKind::Hidden,
        pinned: false,
        updated_us: Some(1),
    });
    albums.push(AlbumEntry {
        id: 78,
        name: "Empty Favs".into(),
        file_count: 0,
        cover_file_id: None,
        kind: AlbumKind::Favourites,
        pinned: false,
        updated_us: Some(1),
    });
    advance(&mut state, AlbumsEvent::Reload);
    advance(&mut state, AlbumsEvent::AlbumsLoaded { attempt: 1, albums });
    assert!(advance(&mut state, AlbumsEvent::SelectAlbum(77)).is_empty());
    assert!(advance(&mut state, AlbumsEvent::SelectAlbum(78)).is_empty());
    let fx = advance(&mut state, AlbumsEvent::SelectAlbum(2));
    assert!(matches!(fx.as_slice(), [AlbumsEffect::OpenAlbum(2)]));
}

#[test]
fn a_load_landing_without_a_fresh_resize_still_lays_out() {
    let mut state = AlbumsState::Loading {
        attempt: 0,
        viewport: None,
        generation: 0,
        sort_by: SortBy::DEFAULT,
        visible: None,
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
        sort_by: SortBy::DEFAULT,
        visible: None,
    };
    let fx = advance(&mut state, AlbumsEvent::Retry);
    assert!(
        matches!(
            fx.as_slice(),
            [AlbumsEffect::Load { attempt: 1 }, AlbumsEffect::Rebuild]
        ),
        "Retry asks the caller to run the fresh load"
    );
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
fn retry_saturates_the_attempt_instead_of_overflowing() {
    let mut state = AlbumsState::Failed {
        attempt: u64::MAX,
        message: "down".into(),
        viewport: None,
        generation: 0,
        sort_by: SortBy::DEFAULT,
        visible: None,
    };
    let fx = advance(&mut state, AlbumsEvent::Retry);
    assert!(
        matches!(
            fx.as_slice(),
            [AlbumsEffect::Load { attempt: u64::MAX }, AlbumsEffect::Rebuild]
        ),
        "the max attempt stays fresh so no older answer can match"
    );
    assert!(matches!(state, AlbumsState::Loading { attempt: u64::MAX, .. }));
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
    let fx = advance(&mut state, AlbumsEvent::Reload);
    assert!(
        matches!(fx.as_slice(), [AlbumsEffect::Load { attempt: 1 }]),
        "Reload mints the next attempt"
    );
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
            generation: 1,
            sort_by: SortBy::DEFAULT,
            visible: Some(_),
        }
    ));
}

#[test]
fn chosen_sort_survives_a_reload_through_empty_and_failed() {
    // Electron keeps the sort in a persisted preference, not in the list
    // (`use-gallery-preferences.ts:28-29`), so a list that empties and refills keeps it.
    let mut state = ready_mixed();
    advance(&mut state, AlbumsEvent::ChangeSort(SortBy::NameAsc));
    advance(&mut state, AlbumsEvent::Reload);
    advance(
        &mut state,
        AlbumsEvent::AlbumsLoaded {
            attempt: 1,
            albums: fixture::hidden_only(),
        },
    );
    // A settled list ignores late answers, so the failure needs its own load
    // (round-2 review).
    advance(&mut state, AlbumsEvent::Reload);
    advance(
        &mut state,
        AlbumsEvent::AlbumsFailed {
            attempt: 2,
            message: "down".into(),
        },
    );
    advance(&mut state, AlbumsEvent::Retry);
    advance(
        &mut state,
        AlbumsEvent::AlbumsLoaded {
            attempt: 3,
            albums: fixture::mixed(),
        },
    );
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    assert_eq!(data.sort_by, SortBy::NameAsc);
    assert_eq!(mine_ids(&state), vec![1, 10, 7, 2, 9, 5, 6, 8, 3, 4]);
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
    #[derive(Clone, Copy)]
    enum Init {
        Loading,
        Ready,
        Empty,
        Failed,
    }
    #[derive(Clone, Copy)]
    enum Ev {
        Loaded,
        Failed,
        Reload,
        Retry,
        Select,
        Sort,
        Resize,
        Visible,
        Decoded,
        Dropped,
    }
    let inits = [Init::Loading, Init::Ready, Init::Empty, Init::Failed];
    let evs = [
        Ev::Loaded,
        Ev::Failed,
        Ev::Reload,
        Ev::Retry,
        Ev::Select,
        Ev::Sort,
        Ev::Resize,
        Ev::Visible,
        Ev::Decoded,
        Ev::Dropped,
    ];
    for init in inits {
        for ev in evs {
            let mut state = match init {
                Init::Loading => AlbumsState::Loading {
                    attempt: 0,
                    viewport: None,
                    generation: 0,
                    sort_by: SortBy::DEFAULT,
                    visible: None,
                },
                Init::Ready => ready_mixed(),
                Init::Empty => AlbumsState::Empty {
                    attempt: 0,
                    viewport: None,
                    generation: 0,
                    sort_by: SortBy::DEFAULT,
                    visible: None,
                },
                Init::Failed => AlbumsState::Failed {
                    attempt: 0,
                    message: "down".into(),
                    viewport: None,
                    generation: 0,
                    sort_by: SortBy::DEFAULT,
                    visible: None,
                },
            };
            let event = match ev {
                Ev::Loaded => AlbumsEvent::AlbumsLoaded {
                    attempt: 0,
                    albums: fixture::mixed(),
                },
                Ev::Failed => AlbumsEvent::AlbumsFailed {
                    attempt: 0,
                    message: "x".into(),
                },
                Ev::Reload => AlbumsEvent::Reload,
                Ev::Retry => AlbumsEvent::Retry,
                Ev::Select => AlbumsEvent::SelectAlbum(1),
                Ev::Sort => AlbumsEvent::ChangeSort(SortBy::NameAsc),
                Ev::Resize => AlbumsEvent::Resized {
                    width: 1000.0,
                    scale: 1.0,
                    narrow: false,
                },
                Ev::Visible => AlbumsEvent::VisibleRows(0..3),
                Ev::Decoded => AlbumsEvent::CoverDecoded {
                    id: 1,
                    generation: 0,
                    token: 0,
                    result: Err(ente_media::DecodeError::TooLarge),
                },
                Ev::Dropped => AlbumsEvent::CoverDropped {
                    id: 1,
                    generation: 0,
                    token: 0,
                    reason: ente_media::DropReason::Stale,
                },
            };
            let fx = advance(&mut state, event);
            match (init, ev) {
                (Init::Loading, Ev::Loaded) => {
                    assert!(is_rebuild_only(&fx));
                    assert!(matches!(state, AlbumsState::Ready(_)));
                }
                // Settled lists ignore late answers for their stored attempt: only a new
                // load authorizes the next reply (round-2 review).
                (Init::Empty, Ev::Loaded) => {
                    assert!(fx.is_empty());
                    assert!(matches!(state, AlbumsState::Empty { attempt: 0, .. }));
                }
                (Init::Failed, Ev::Loaded) => {
                    assert!(fx.is_empty());
                    assert!(matches!(state, AlbumsState::Failed { attempt: 0, .. }));
                }
                (Init::Ready, Ev::Loaded) => {
                    // A duplicate of the answer that produced this list: only `Reload`
                    // mints the next attempt, so this changes nothing.
                    assert!(fx.is_empty());
                    assert!(matches!(state, AlbumsState::Ready(_)));
                }
                (Init::Loading, Ev::Failed) => {
                    assert!(is_rebuild_only(&fx));
                    assert!(matches!(state, AlbumsState::Failed { attempt: 0, .. }));
                }
                (Init::Empty, Ev::Failed) => {
                    assert!(fx.is_empty());
                    assert!(matches!(state, AlbumsState::Empty { attempt: 0, .. }));
                }
                (Init::Failed, Ev::Failed) => {
                    assert!(fx.is_empty());
                    assert!(matches!(state, AlbumsState::Failed { attempt: 0, .. }));
                }
                (Init::Ready, Ev::Failed) => {
                    assert!(fx.is_empty());
                    assert!(matches!(state, AlbumsState::Ready(_)));
                }
                (Init::Loading, Ev::Reload) => {
                    assert!(fx.is_empty());
                    assert!(matches!(state, AlbumsState::Loading { attempt: 0, .. }));
                }
                (Init::Ready, Ev::Reload) => {
                    assert!(matches!(fx.as_slice(), [AlbumsEffect::Load { attempt: 1 }]));
                    assert!(matches!(
                        &state,
                        AlbumsState::Ready(d)
                            if d.attempt == 0 && d.reload == ReloadState::InFlight { attempt: 1 }
                    ));
                }
                (Init::Empty, Ev::Reload) => {
                    assert!(matches!(
                        fx.as_slice(),
                        [AlbumsEffect::Load { attempt: 1 }, AlbumsEffect::Rebuild]
                    ));
                    assert!(matches!(state, AlbumsState::Loading { attempt: 1, .. }));
                }
                (Init::Failed, Ev::Reload) => {
                    assert!(matches!(
                        fx.as_slice(),
                        [AlbumsEffect::Load { attempt: 1 }, AlbumsEffect::Rebuild]
                    ));
                    assert!(matches!(state, AlbumsState::Loading { attempt: 1, .. }));
                }
                (Init::Failed, Ev::Retry) => {
                    assert!(matches!(
                        fx.as_slice(),
                        [AlbumsEffect::Load { attempt: 1 }, AlbumsEffect::Rebuild]
                    ));
                    assert!(matches!(state, AlbumsState::Loading { attempt: 1, .. }));
                }
                (Init::Loading, Ev::Retry) => {
                    assert!(fx.is_empty());
                    assert!(matches!(state, AlbumsState::Loading { attempt: 0, .. }));
                }
                (Init::Empty, Ev::Retry) => {
                    assert!(fx.is_empty());
                    assert!(matches!(state, AlbumsState::Empty { attempt: 0, .. }));
                }
                (Init::Ready, Ev::Retry) => {
                    assert!(fx.is_empty());
                    assert!(matches!(state, AlbumsState::Ready(_)));
                }
                (Init::Ready, Ev::Select) => {
                    assert!(matches!(fx.as_slice(), [AlbumsEffect::OpenAlbum(1)]));
                    assert!(matches!(state, AlbumsState::Ready(_)));
                }
                (Init::Ready, Ev::Sort) => {
                    assert!(is_rebuild_only(&fx));
                    assert!(matches!(
                        &state,
                        AlbumsState::Ready(d) if d.sort_by == SortBy::NameAsc
                    ));
                }
                (Init::Ready, Ev::Resize) => {
                    assert!(is_rebuild_only(&fx));
                    assert!(matches!(
                        &state,
                        AlbumsState::Ready(d) if matches!(d.layout, LayoutState::Measured(_))
                    ));
                }
                (Init::Ready, Ev::Visible) => {
                    assert!(fx.is_empty());
                    assert!(matches!(
                        &state,
                        AlbumsState::Ready(d) if d.visible == Some(0..3)
                    ));
                }
                (Init::Loading, Ev::Resize) => {
                    assert!(fx.is_empty());
                    assert!(matches!(state, AlbumsState::Loading { viewport: Some(_), .. }));
                }
                (Init::Empty, Ev::Resize) => {
                    assert!(fx.is_empty());
                    assert!(matches!(state, AlbumsState::Empty { viewport: Some(_), .. }));
                }
                (Init::Failed, Ev::Resize) => {
                    assert!(fx.is_empty());
                    assert!(matches!(state, AlbumsState::Failed { viewport: Some(_), .. }));
                }
                (Init::Loading, Ev::Select | Ev::Visible | Ev::Decoded | Ev::Dropped) => {
                    assert!(fx.is_empty());
                    assert!(matches!(
                        state,
                        AlbumsState::Loading {
                            attempt: 0,
                            viewport: None,
                            ..
                        }
                    ));
                }
                (Init::Loading, Ev::Sort) => {
                    assert!(fx.is_empty());
                    assert!(matches!(
                        state,
                        AlbumsState::Loading {
                            attempt: 0,
                            viewport: None,
                            sort_by: SortBy::NameAsc,
                            ..
                        }
                    ));
                }
                (Init::Empty, Ev::Select | Ev::Visible | Ev::Decoded | Ev::Dropped) => {
                    assert!(fx.is_empty());
                    assert!(matches!(
                        state,
                        AlbumsState::Empty {
                            attempt: 0,
                            viewport: None,
                            ..
                        }
                    ));
                }
                (Init::Empty, Ev::Sort) => {
                    assert!(fx.is_empty());
                    assert!(matches!(
                        state,
                        AlbumsState::Empty {
                            attempt: 0,
                            viewport: None,
                            sort_by: SortBy::NameAsc,
                            ..
                        }
                    ));
                }
                (Init::Failed, Ev::Select | Ev::Visible | Ev::Decoded | Ev::Dropped) => {
                    assert!(fx.is_empty());
                    assert!(matches!(
                        state,
                        AlbumsState::Failed {
                            attempt: 0,
                            viewport: None,
                            ..
                        }
                    ));
                }
                (Init::Failed, Ev::Sort) => {
                    assert!(fx.is_empty());
                    assert!(matches!(
                        state,
                        AlbumsState::Failed {
                            attempt: 0,
                            viewport: None,
                            sort_by: SortBy::NameAsc,
                            ..
                        }
                    ));
                }
                (Init::Ready, Ev::Decoded | Ev::Dropped) => {
                    assert!(fx.is_empty());
                    assert!(matches!(state, AlbumsState::Ready(_)));
                }
            }
        }
    }
}
