use super::*;
use AlbumPageEffect as Fx;
use AlbumPageEvent as E;
use AlbumPageState as S;

fn header() -> Header {
    Header {
        id: 37,
        name: "Trip".into(),
        file_count: 3,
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
    assert_eq!(
        step(&mut state, E::Open(header(), ticket(1))),
        [Fx::Read(
            ticket(1),
            Query::AlbumFiles {
                collection: 37,
                limit: 256,
                offset: 0
            }
        )]
    );
    assert!(step(&mut state, E::Loaded(ticket(1), Ok(tiles()))).is_empty());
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
    assert_eq!(step(&mut state, E::Retry(ticket(3))), [Fx::Read(ticket(3), query)]);
    step(&mut state, E::Loaded(ticket(2), Ok(tiles())));
    assert!(matches!(state, S::Loading { ticket: t, .. } if t == ticket(3)));
    let last = || {
        Box::new([Tile {
            id: 9,
            creation_time: 70,
        }]) as Box<[Tile]>
    };
    step(&mut state, E::Loaded(ticket(3), Ok(last())));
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
#[ignore = "AP2 menu eligibility"]
fn hidden_owned_album_offers_unhide_without_archive() {}

#[test]
#[ignore = "AP3 navigation journey"]
fn album_suggestion_opens_saved_order_and_back_restores_albums() {}
