use super::*;
use AlbumPageEffect as Fx;
use AlbumPageEvent as E;
use AlbumPageState as S;

fn header() -> Header {
    Header {
        id: 37,
        name: "Trip".into(),
        kind: CollectionKind::Album,
        share: Share::Owned,
        sort_by: AlbumSort::Date,
        file_count: 3,
        cover_file_id: Some(40),
        section: AlbumSection::Normal,
    }
}

fn ticket(attempt: u64) -> QueryTicket {
    QueryTicket { generation: 5, attempt }
}

fn tiles() -> Box<[Tile]> {
    Box::new([
        Tile {
            id: 40,
            creation_time: 100,
        },
        Tile {
            id: 12,
            creation_time: 80,
        },
    ])
}

fn opened() -> AlbumPageState {
    let mut state = S::Closed;
    assert_eq!(step(&mut state, E::Open(header(), ticket(1))), [resolve_effect(1)]);
    let read = ticket(100);
    assert_eq!(
        step(&mut state, E::Resolved(ticket(1), Ok(header()), read)),
        [Fx::Read(
            read,
            Query::AlbumFiles {
                collection: 37,
                limit: 256,
                offset: 0
            }
        )]
    );
    assert!(step(&mut state, E::Loaded(read, Ok(tiles()))).is_empty());
    assert_eq!(
        state,
        S::Ready(Window {
            header: header(),
            offset: 0,
            tiles: tiles()
        })
    );
    state
}

#[test]
fn open_resolves_the_summary_before_reading_any_files() {
    let mut state = S::Closed;
    assert_eq!(
        step(&mut state, E::Open(header(), ticket(1))),
        [resolve_effect(1)],
        "an overview tile's header is stale: Open resolves it first"
    );
    assert_eq!(
        step(&mut state, E::Resolved(ticket(1), Ok(header()), ticket(2))),
        [Fx::Read(
            ticket(2),
            Query::AlbumFiles {
                collection: 37,
                limit: 256,
                offset: 0
            }
        )]
    );
}

#[test]
fn short_window_then_failure_retries_same_offset_and_rejects_old_success() {
    let mut state = opened();
    let query = Query::AlbumFiles {
        collection: 37,
        limit: 256,
        offset: 2,
    };
    assert_eq!(
        step(
            &mut state,
            E::Seek {
                offset: 2,
                ticket: ticket(2)
            }
        ),
        [Fx::Read(ticket(2), query.clone())]
    );
    step(&mut state, E::Loaded(ticket(2), Err(QueryFailure::Busy)));
    assert_eq!(step(&mut state, E::Retry(ticket(3))), [resolve_effect(3)]);
    assert_eq!(
        step(&mut state, E::Resolved(ticket(3), Ok(header()), ticket(4))),
        [Fx::Read(ticket(4), query)]
    );
    step(&mut state, E::Loaded(ticket(2), Ok(tiles())));
    assert!(matches!(state, S::Loading { ticket: t, .. } if t == ticket(4)));
    let last = || {
        Box::new([Tile {
            id: 9,
            creation_time: 70,
        }]) as Box<[Tile]>
    };
    step(&mut state, E::Loaded(ticket(4), Ok(last())));
    assert_eq!(
        state,
        S::Ready(Window {
            header: header(),
            offset: 2,
            tiles: last()
        })
    );
}

#[test]
fn failed_hide_keeps_grid_and_late_hide_cannot_complete_archive() {
    let mut state = opened();
    assert_eq!(
        step(&mut state, E::Change(LibraryVisibility::Hidden, 71)),
        [Fx::Write(MutateRequest::SetCollectionVisibility {
            attempt: 71,
            collection: 37,
            visibility: LibraryVisibility::Hidden
        })]
    );
    assert_eq!(
        step(&mut state, E::Changed(71, Err(MutateFailure::Transient))),
        [Fx::ShowError(MutateFailure::Transient)]
    );
    assert_eq!(state, opened());
    step(&mut state, E::Change(LibraryVisibility::Archived, 72));
    assert!(step(&mut state, E::Changed(71, Ok(()))).is_empty());
    assert_eq!(
        step(&mut state, E::Changed(72, Ok(()))),
        [Fx::RefreshAfterChange {
            from: AlbumSection::Normal,
            target: LibraryVisibility::Archived
        }]
    );
    assert_eq!(state, S::Closed);
}

#[test]
fn back_cancels_hidden_read_and_late_answers_stay_quiet() {
    let mut state = S::Closed;
    step(
        &mut state,
        E::Open(
            Header {
                section: AlbumSection::Hidden,
                ..header()
            },
            ticket(1),
        ),
    );
    assert_eq!(
        step(&mut state, E::Back),
        [Fx::Cancel(ticket(1)), Fx::Return(AlbumSection::Hidden)]
    );
    for _ in 0..1000 {
        assert!(step(&mut state, E::Loaded(ticket(1), Ok(tiles()))).is_empty());
        assert_eq!(state, S::Closed);
    }
}

#[test]
#[ignore = "AP1 grid scenes"]
fn empty_album_keeps_header_and_back() {}

#[test]
fn hidden_owned_album_offers_unhide_without_archive() {
    let hidden = Header {
        section: AlbumSection::Hidden,
        ..header()
    };
    assert!(!hidden.allows(LibraryVisibility::Archived));
    assert!(hidden.allows(LibraryVisibility::Visible));
    let incoming = Header {
        share: Share::Incoming {
            role: ente_sync::ShareRole::Viewer,
        },
        ..hidden
    };
    assert!(incoming.allows(LibraryVisibility::Archived));
}

#[test]
#[ignore = "AP2 overflow"]
fn dismissed_menu_restores_header_focus() {}

#[test]
#[ignore = "AP3 navigation journey"]
fn album_suggestion_opens_saved_order_and_back_restores_albums() {}

#[test]
fn retired_generation_cannot_populate_reopened_empty_album() {
    let mut state = S::Closed;
    step(&mut state, E::Open(header(), ticket(1)));
    assert_eq!(step(&mut state, E::Retire), [Fx::Cancel(ticket(1))]);
    let current = QueryTicket {
        generation: 6,
        attempt: 1,
    };
    let read = QueryTicket {
        generation: 6,
        attempt: 101,
    };
    let empty = || Header {
        file_count: 0,
        ..header()
    };
    step(&mut state, E::Open(empty(), current));
    step(&mut state, E::Loaded(ticket(1), Ok(tiles())));
    assert!(matches!(state, S::Resolving { ticket: t, .. } if t == current));
    step(&mut state, E::Resolved(current, Ok(empty()), read));
    step(&mut state, E::Loaded(current, Ok(tiles())));
    assert!(matches!(state, S::Loading { ticket: t, .. } if t == read));
    step(&mut state, E::Loaded(read, Ok(Box::default())));
    assert_eq!(
        state,
        S::Ready(Window {
            header: empty(),
            offset: 0,
            tiles: Box::default()
        })
    );
}

#[test]
fn retired_write_cannot_navigate_away_from_new_album() {
    let mut state = opened();
    step(&mut state, E::Change(LibraryVisibility::Hidden, 71));
    assert!(matches!(state, S::Changing { .. }));
    assert!(step(&mut state, E::Retire).is_empty());
    step(&mut state, E::Open(Header { id: 99, ..header() }, ticket(2)));
    assert!(step(&mut state, E::Changed(71, Ok(()))).is_empty());
    assert!(matches!(
        state,
        S::Resolving {
            header: Header { id: 99, .. },
            ..
        }
    ));
}

fn resolve_effect(attempt: u64) -> Fx {
    Fx::Resolve {
        ticket: ticket(attempt),
        collection: 37,
        section: AlbumSection::Normal,
    }
}

fn at_end() -> AlbumPageState {
    let mut state = opened();
    step(
        &mut state,
        E::Seek {
            offset: 2,
            ticket: ticket(2),
        },
    );
    state
}

#[test]
fn retry_after_growth_refreshes_count_and_cover_at_same_offset() {
    let mut state = at_end();
    // Two members now fit beyond index 1, but the old summary only knew about one.
    step(&mut state, E::Loaded(ticket(2), Ok(tiles())));
    assert!(matches!(
        state,
        S::Failed {
            error: QueryFailure::Store,
            ..
        }
    ));
    assert_eq!(step(&mut state, E::Retry(ticket(3))), [resolve_effect(3)]);
    let grown = || Header {
        file_count: 4,
        cover_file_id: Some(12),
        ..header()
    };
    step(&mut state, E::Resolved(ticket(3), Ok(grown()), ticket(4)));
    step(&mut state, E::Loaded(ticket(4), Ok(tiles())));
    assert_eq!(
        state,
        S::Ready(Window {
            header: grown(),
            offset: 2,
            tiles: tiles()
        })
    );
}

#[test]
fn sync_supersedes_file_and_header_reads_and_clamps_after_shrink() {
    let mut state = at_end();
    assert_eq!(
        step(&mut state, E::ReplicaChanged(ticket(3))),
        [Fx::Cancel(ticket(2)), resolve_effect(3)]
    );
    assert_eq!(
        step(&mut state, E::ReplicaChanged(ticket(4))),
        [Fx::Cancel(ticket(3)), resolve_effect(4)]
    );
    assert!(step(&mut state, E::Loaded(ticket(2), Ok(tiles()))).is_empty());
    assert!(step(&mut state, E::Resolved(ticket(3), Ok(header()), ticket(5))).is_empty());
    let smaller = Header {
        file_count: 2,
        ..header()
    };
    assert_eq!(
        step(&mut state, E::Resolved(ticket(4), Ok(smaller), ticket(6))),
        [Fx::Read(
            ticket(6),
            Query::AlbumFiles {
                collection: 37,
                offset: 1,
                limit: 256
            }
        )]
    );
    step(
        &mut state,
        E::Loaded(
            ticket(6),
            Ok(Box::new([Tile {
                id: 12,
                creation_time: 80,
            }])),
        ),
    );
    assert_eq!(step(&mut state, E::ReplicaChanged(ticket(7))), [resolve_effect(7)]);
    let empty = || Header {
        file_count: 0,
        cover_file_id: None,
        ..header()
    };
    step(&mut state, E::Resolved(ticket(7), Ok(empty()), ticket(8)));
    step(&mut state, E::Loaded(ticket(8), Ok(Box::default())));
    assert_eq!(
        state,
        S::Ready(Window {
            header: empty(),
            offset: 0,
            tiles: Box::default()
        })
    );
}

#[test]
fn sync_during_write_never_restores_invalidated_tiles_on_failure() {
    let mut state = opened();
    step(&mut state, E::Change(LibraryVisibility::Hidden, 71));
    step(&mut state, E::ReplicaChanged(ticket(2)));
    step(&mut state, E::ReplicaChanged(ticket(3)));
    assert!(step(&mut state, E::Changed(70, Ok(()))).is_empty());
    assert_eq!(
        step(&mut state, E::Changed(71, Err(MutateFailure::Transient))),
        [resolve_effect(3), Fx::ShowError(MutateFailure::Transient)]
    );
    assert_eq!(
        step(&mut state, E::Back),
        [Fx::Cancel(ticket(3)), Fx::Return(AlbumSection::Normal)]
    );
    assert!(step(&mut state, E::Resolved(ticket(3), Ok(header()), ticket(4))).is_empty());
    assert_eq!(state, S::Closed);
}
