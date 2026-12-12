//! Paged loader behaviour: aggregation, ticket/offset fencing, terminal failures, overflow
//! and the engine-summary mapping. Pure `step` tests; no engine or threads.
#![forbid(unsafe_code)]

use ente_sync::{
    AlbumList, AlbumSection, AlbumSort, AlbumSummary, CollectionKind, Query, QueryAnswer, QueryFailure, QueryTicket,
    Share, ShareRole,
};

use super::loader::{LoaderEffect, LoaderEvent, LoaderState, entry, step};
use crate::machine::{AlbumKind, MAX_ALBUMS, Section};

fn summary(id: i64, kind: CollectionKind, share: Share, name: &str) -> AlbumSummary {
    AlbumSummary {
        id,
        kind,
        name: name.into(),
        owner_id: 1,
        share,
        file_count: 3,
        cover: Some(id * 10),
        latest_file: Some(id * 10),
        updation_time: id * 100,
        archived: false,
        pinned: false,
        sharee_pinned: false,
        asc: false,
        sort_by: AlbumSort::Date,
    }
}

#[test]
fn album_page_uses_the_overview_cover_even_when_it_is_not_the_latest_file() {
    let mut album = summary(37, CollectionKind::Album, Share::Owned, "Trip");
    album.cover = Some(42);
    let Some(overview) = entry(album.clone()) else {
        panic!("owned album belongs in the overview");
    };
    let header = crate::page::Header::from_summary(AlbumSection::Normal, album);
    assert_eq!(header.cover_file_id, Some(42));
    assert_eq!(header.cover_file_id, overview.cover_file_id);
}

fn page(ids: &[i64], next: Option<usize>) -> QueryAnswer {
    QueryAnswer::Albums(AlbumList {
        albums: ids
            .iter()
            .map(|&id| summary(id, CollectionKind::Album, Share::Owned, &format!("album {id}")))
            .collect(),
        pseudo: Vec::new(),
        next_offset: next,
    })
}

fn start() -> (LoaderState, QueryTicket) {
    let mut state = LoaderState::Idle;
    let fx = step(
        &mut state,
        LoaderEvent::Load {
            attempt: 4,
            generation: 7,
            ticket: 9,
        },
    );
    let [LoaderEffect::Query { ticket, query }] = fx.as_slice() else {
        panic!("a load starts one page");
    };
    assert_eq!(
        *query,
        Query::Albums {
            section: AlbumSection::Normal,
            limit: ente_sync::MAX_QUERY_PAGE,
            offset: 0
        }
    );
    (state, *ticket)
}

#[test]
fn pages_aggregate_in_order_until_next_offset_is_absent() {
    let (mut state, first) = start();
    let fx = step(
        &mut state,
        LoaderEvent::Answer {
            ticket: first,
            query: Query::Albums {
                section: AlbumSection::Normal,
                limit: ente_sync::MAX_QUERY_PAGE,
                offset: 0,
            },
            result: Ok(page(&[1, 2], Some(2))),
        },
    );
    let [LoaderEffect::Query { ticket, query }] = fx.as_slice() else {
        panic!("a non-final page requests the next one");
    };
    assert_eq!(
        *ticket,
        QueryTicket {
            generation: 7,
            attempt: 10
        }
    );
    assert_eq!(
        *query,
        Query::Albums {
            section: AlbumSection::Normal,
            limit: ente_sync::MAX_QUERY_PAGE,
            offset: 2
        }
    );
    let fx = step(
        &mut state,
        LoaderEvent::Answer {
            ticket: *ticket,
            query: query.clone(),
            result: Ok(page(&[3], None)),
        },
    );
    let [LoaderEffect::Loaded { attempt, albums }] = fx.as_slice() else {
        panic!("the last page emits one complete answer");
    };
    assert_eq!(*attempt, 4);
    assert_eq!(albums.iter().map(|album| album.id).collect::<Vec<_>>(), vec![1, 2, 3]);
    assert!(matches!(state, LoaderState::Idle));
}

#[test]
fn stale_ticket_offset_or_non_album_query_changes_nothing() {
    let (mut state, live) = start();
    for (ticket, query) in [
        (
            QueryTicket {
                generation: 7,
                attempt: live.attempt + 1,
            },
            Query::Albums {
                section: AlbumSection::Normal,
                limit: 10,
                offset: 0,
            },
        ),
        (
            live,
            Query::Albums {
                section: AlbumSection::Normal,
                limit: 10,
                offset: 1,
            },
        ),
        (live, Query::Archive { limit: 1, offset: 0 }),
    ] {
        let fx = step(
            &mut state,
            LoaderEvent::Answer {
                ticket,
                query,
                result: Ok(page(&[99], None)),
            },
        );
        assert!(fx.is_empty(), "a mismatched answer is stale");
        assert!(matches!(state, LoaderState::Loading(_)));
    }
    // The live ticket still completes.
    let fx = step(
        &mut state,
        LoaderEvent::Answer {
            ticket: live,
            query: Query::Albums {
                section: AlbumSection::Normal,
                limit: 10,
                offset: 0,
            },
            result: Ok(page(&[5], None)),
        },
    );
    assert!(matches!(fx.as_slice(), [LoaderEffect::Loaded { .. }]));
}

#[test]
fn a_page_failure_retires_the_load_without_a_partial_list() {
    let (mut state, live) = start();
    let fx = step(
        &mut state,
        LoaderEvent::Answer {
            ticket: live,
            query: Query::Albums {
                section: AlbumSection::Normal,
                limit: 10,
                offset: 0,
            },
            result: Err(QueryFailure::Store),
        },
    );
    let [LoaderEffect::Failed { attempt, message }] = fx.as_slice() else {
        panic!("a failure is terminal for the attempt");
    };
    assert_eq!(*attempt, 4);
    assert!(message.contains("replica"));
    assert!(matches!(state, LoaderState::Idle));
    // Nothing later can resurrect the retired attempt.
    let fx = step(
        &mut state,
        LoaderEvent::Answer {
            ticket: live,
            query: Query::Albums {
                section: AlbumSection::Normal,
                limit: 10,
                offset: 0,
            },
            result: Ok(page(&[1], None)),
        },
    );
    assert!(fx.is_empty());
}

#[test]
fn an_aggregate_over_the_admission_bound_fails_closed() {
    let (mut state, first) = start();
    let ids: Vec<i64> = (0..MAX_ALBUMS as i64).collect();
    let fx = step(
        &mut state,
        LoaderEvent::Answer {
            ticket: first,
            query: Query::Albums {
                section: AlbumSection::Normal,
                limit: 10,
                offset: 0,
            },
            result: Ok(page(&ids, Some(ids.len()))),
        },
    );
    let [LoaderEffect::Query { ticket, .. }] = fx.as_slice() else {
        panic!("the bound is only exceeded by the next page");
    };
    let fx = step(
        &mut state,
        LoaderEvent::Answer {
            ticket: *ticket,
            query: Query::Albums {
                section: AlbumSection::Normal,
                limit: 10,
                offset: ids.len(),
            },
            result: Ok(page(&[9_999], None)),
        },
    );
    assert!(
        matches!(fx.as_slice(), [LoaderEffect::Failed { attempt: 4, .. }]),
        "an oversized aggregate fails instead of truncating"
    );
    assert!(matches!(state, LoaderState::Idle));
}

#[test]
fn a_page_that_does_not_advance_fails_instead_of_paging_forever() {
    let (mut state, live) = start();
    let fx = step(
        &mut state,
        LoaderEvent::Answer {
            ticket: live,
            query: Query::Albums {
                section: AlbumSection::Normal,
                limit: 10,
                offset: 0,
            },
            result: Ok(page(&[1], Some(0))),
        },
    );
    assert!(matches!(fx.as_slice(), [LoaderEffect::Failed { .. }]));
    assert!(matches!(state, LoaderState::Idle));
}

#[test]
fn summaries_map_to_overview_kinds_and_skip_unshown_rows() {
    let owned = entry(summary(1, CollectionKind::Album, Share::Owned, "owned")).unwrap();
    assert_eq!(owned.kind, AlbumKind::Album);
    let outgoing = entry(summary(2, CollectionKind::Album, Share::SharedOutgoing, "outgoing")).unwrap();
    assert_eq!(outgoing.kind, AlbumKind::SharedByMe);
    let link = entry(summary(3, CollectionKind::Folder, Share::SharedOnlyViaLink, "link")).unwrap();
    assert_eq!(link.kind, AlbumKind::SharedByMe);
    let incoming = entry(summary(
        4,
        CollectionKind::Album,
        Share::Incoming {
            role: ShareRole::Viewer,
        },
        "incoming",
    ))
    .unwrap();
    assert_eq!(incoming.kind, AlbumKind::SharedWithMe);
    assert_eq!(
        entry(summary(5, CollectionKind::Favorites, Share::Owned, "fav"))
            .unwrap()
            .kind,
        AlbumKind::Favourites
    );
    assert_eq!(
        entry(summary(6, CollectionKind::Uncategorized, Share::Owned, "unc"))
            .unwrap()
            .kind,
        AlbumKind::Uncategorized
    );
    assert_eq!(
        entry(summary(7, CollectionKind::Hidden, Share::Owned, "hidden"))
            .unwrap()
            .kind,
        AlbumKind::Hidden
    );
    assert!(
        entry(summary(8, CollectionKind::Quicklink, Share::Owned, "quick")).is_none(),
        "quickLink rows never reach the overview"
    );
    assert!(
        entry(summary(9, CollectionKind::Unknown, Share::Owned, "future")).is_none(),
        "an unknown kind fails closed"
    );
    let mut archived = summary(10, CollectionKind::Album, Share::Owned, "archived");
    archived.archived = true;
    assert!(entry(archived).is_none());
    let mut pinned = summary(11, CollectionKind::Favorites, Share::Owned, "pinned favourite");
    pinned.pinned = true;
    assert!(entry(pinned).unwrap().pinned);
    let mut sharee_pinned = summary(12, CollectionKind::Album, Share::Owned, "sharee pinned");
    sharee_pinned.sharee_pinned = true;
    assert!(entry(sharee_pinned).unwrap().pinned);
}

#[test]
fn quicklink_rows_drop_only_without_sharees() {
    // The official `quickLink` attribute needs an empty sharee list (`reducer.ts:979-985`),
    // so a quicklink-kind collection shared with people still reaches the overview.
    assert!(
        entry(summary(1, CollectionKind::Quicklink, Share::Owned, "quick")).is_none(),
        "an owned quicklink has no sharees and stays filtered"
    );
    assert!(
        entry(summary(2, CollectionKind::Quicklink, Share::SharedOnlyViaLink, "link")).is_none(),
        "a link-only quicklink also has no sharees"
    );
    assert_eq!(
        entry(summary(
            3,
            CollectionKind::Quicklink,
            Share::SharedOutgoing,
            "shared quick"
        ))
        .unwrap()
        .kind,
        AlbumKind::SharedByMe
    );
    assert_eq!(
        entry(summary(
            4,
            CollectionKind::Quicklink,
            Share::SharedViaLink,
            "shared quick link"
        ))
        .unwrap()
        .kind,
        AlbumKind::SharedByMe
    );
    assert_eq!(
        entry(summary(
            5,
            CollectionKind::Quicklink,
            Share::Incoming {
                role: ShareRole::Collaborator,
            },
            "incoming quick"
        ))
        .unwrap()
        .kind,
        AlbumKind::SharedWithMe
    );
}

#[test]
fn ownership_decides_shared_favourites_before_the_kind() {
    // Official summary (`reducer.ts:944-1017` at 82415edd): incoming favourites are
    // `sharedIncoming` (renamed to the `shared_favorites` fallback), while the user's own
    // shared favourites keep `userFavorites` and also gain the shared attributes.
    let incoming = entry(summary(
        1,
        CollectionKind::Favorites,
        Share::Incoming {
            role: ShareRole::Viewer,
        },
        "Favorites",
    ))
    .unwrap();
    assert_eq!(incoming.kind, AlbumKind::SharedWithMe);
    assert_eq!(incoming.name, "Shared favorites");
    assert_eq!(incoming.kind.sections(), &[Section::Mine, Section::SharedWithYou]);

    for share in [Share::SharedOutgoing, Share::SharedViaLink, Share::SharedOnlyViaLink] {
        let outgoing = entry(summary(2, CollectionKind::Favorites, share, "Favorites")).unwrap();
        assert_eq!(outgoing.kind, AlbumKind::SharedFavourites);
        assert_eq!(outgoing.name, "Favorites");
        assert_eq!(outgoing.kind.sections(), &[Section::Mine, Section::SharedByMe]);
    }

    // Unshared favourites are unchanged, and an empty one still hides (the official
    // `hideFromCollectionBar` rule applies to `userFavorites` only).
    let owned = entry(summary(3, CollectionKind::Favorites, Share::Owned, "Favorites")).unwrap();
    assert_eq!(owned.kind, AlbumKind::Favourites);
    assert_eq!(owned.kind.sections(), &[Section::Mine]);
}
