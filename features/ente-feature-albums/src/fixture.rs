//! Deterministic fixture album lists for scenes and headless tests (no network or
//! credentials). Labelled fixtures: every constructor documents what it builds.

use crate::machine::{AlbumEntry, AlbumKind};

fn entry(id: i64, name: &str, file_count: u64, kind: AlbumKind, updated_us: i64) -> AlbumEntry {
    AlbumEntry {
        id,
        name: name.into(),
        file_count,
        cover_file_id: Some(id * 1_000 + 7),
        kind,
        pinned: false,
        updated_us: Some(updated_us),
    }
}

/// The overview scene: favourites plus owned, shared-by-you and shared-with-you albums.
/// `updated_us` values are spaced a day apart so the default `UpdatedDesc` order is stable.
pub fn mixed() -> Vec<AlbumEntry> {
    let day: i64 = 86_400_000_000;
    let base: i64 = 1_764_590_400_000_000;
    vec![
        entry(1, "Favorites", 42, AlbumKind::Favourites, base),
        entry(2, "Camera", 318, AlbumKind::Album, base - day),
        entry(3, "Screenshots", 57, AlbumKind::Album, base - 2 * day),
        entry(4, "Uncategorized", 12, AlbumKind::Uncategorized, base - 3 * day),
        entry(5, "Family trip", 96, AlbumKind::SharedByMe, base - 4 * day),
        entry(6, "House hunting", 23, AlbumKind::SharedByMe, base - 5 * day),
        entry(7, "Aunt June", 134, AlbumKind::SharedWithMe, base - 6 * day),
        entry(8, "Reading club", 8, AlbumKind::SharedWithMe, base - 7 * day),
        AlbumEntry {
            id: 9,
            name: "Empty draft".into(),
            file_count: 0,
            cover_file_id: None,
            kind: AlbumKind::Album,
            pinned: false,
            updated_us: Some(base - 8 * day),
        },
        entry(10, "Pinned board", 64, AlbumKind::Album, base - 9 * day),
    ]
    .into_iter()
    .map(|mut album| {
        if album.id == 10 {
            album.pinned = true;
        }
        album
    })
    .collect()
}

/// A library whose albums are all incoming shares (the `albums-shared` scene).
pub fn shared_only() -> Vec<AlbumEntry> {
    let day: i64 = 86_400_000_000;
    let base: i64 = 1_764_590_400_000_000;
    vec![
        entry(21, "Aunt June", 134, AlbumKind::SharedWithMe, base),
        entry(22, "Reading club", 8, AlbumKind::SharedWithMe, base - day),
        entry(23, "Cousins", 51, AlbumKind::SharedWithMe, base - 2 * day),
    ]
}

/// An empty Favourites plus one hidden collection: both are filtered out of the overview,
/// so this loads `Empty` (pinned by `empty_favourites_and_hidden_load_empty`).
pub fn hidden_only() -> Vec<AlbumEntry> {
    vec![
        AlbumEntry {
            id: 31,
            name: "Favorites".into(),
            file_count: 0,
            cover_file_id: None,
            kind: AlbumKind::Favourites,
            pinned: false,
            updated_us: Some(1_764_590_400_000_000),
        },
        entry(32, ".Hidden", 5, AlbumKind::Hidden, 1_764_590_300_000_000),
    ]
}
