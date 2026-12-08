//! Overview sectioning and sort-priority pins (favourites, shared favourites, incoming
//! shares), split from `machine_tests.rs` to stay under the 800-line cap.
#![forbid(unsafe_code)]

use super::machine::*;
use super::machine_tests::{mine_ids, ready_mixed, section_ids};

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
fn shared_favourites_keep_favourites_priority_and_incoming_sort_as_other() {
    // `reducer.ts:944-1017`: ownership decides first. An own shared favourites stays
    // `userFavorites` (priority 8, also in Shared by you); an incoming favourites is
    // `sharedIncoming` (priority other unless sharee-pinned, only Shared with you + Ente).
    let albums = vec![
        AlbumEntry {
            id: 1,
            name: "Favorites".into(),
            file_count: 5,
            cover_file_id: None,
            kind: AlbumKind::SharedFavourites,
            pinned: false,
            updated_us: Some(10),
        },
        AlbumEntry {
            id: 2,
            name: "Shared favorites".into(),
            file_count: 4,
            cover_file_id: None,
            kind: AlbumKind::SharedWithMe,
            pinned: false,
            updated_us: Some(300),
        },
        AlbumEntry {
            id: 3,
            name: "Camera".into(),
            file_count: 9,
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
    assert_eq!(mine_ids(&state), vec![1, 2, 3]);
    assert_eq!(section_ids(&state, Section::SharedByMe), vec![1]);
    assert_eq!(section_ids(&state, Section::SharedWithYou), vec![2]);
}

#[test]
fn default_sort_is_updated_desc_with_favourites_first() {
    let state = ready_mixed();
    assert_eq!(mine_ids(&state), vec![1, 10, 2, 3, 4, 5, 6, 7, 8, 9]);
}
