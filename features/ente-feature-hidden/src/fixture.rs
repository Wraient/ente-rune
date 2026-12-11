//! Offline Hidden scenes: fixture pages and selections enter through the real
//! [`crate::view`] transitions; no direct state writes, workers, files, network or credentials.
//! Thumbnails are synthetic pixels by file id (`ente_media::synthetic`), bound as
//! [`rune::Pixels`]. H3 registers [`SCENES`] as `--scene` names; this crate's ignored
//! `dump_scene_pngs` renders them for manual review.
//!
//! `Query::Albums { Hidden }` returns the default-hidden collection too (kind
//! [`CollectionKind::Hidden`]); the screen filters it out of the card list exactly as official
//! hides the `hideFromCollectionBar` summary (`reducer.ts:968-972`).

#![forbid(unsafe_code)]

use ente_media::synthetic;
use ente_store::File as StoreFile;
use ente_sync::{AlbumSort, AlbumSummary, CollectionKind, MutateFailure, MutateReply, Share};
use rune::Pixels;

use crate::machine::{HiddenGateEvent, HiddenItem, HiddenPasswordHint, HiddenViewEffect, HiddenViewEvent};
use crate::screen::{Destination, HiddenScreen};

/// The signed-in user of every scene (nonzero, like the machine tests).
pub const USER_ID: i64 = 7;

/// Somebody else's file for mixed-owner selections.
pub const OTHER_ID: i64 = 99;

/// The user's default-hidden album (kind `Hidden`; never a card).
pub const DEFAULT_HIDDEN: i64 = 2;

/// Two user-hidden albums (kind `Album`, visibility hidden), shown as cards.
pub const ALBUM_TRAVEL: i64 = 31;
pub const ALBUM_FAMILY: i64 = 32;

/// The fixed "now" of every scene (epoch microseconds).
pub const NOW_MICROS: i64 = 1_765_000_000_000_000;

pub const SCENES: &[&str] = &[
    "hidden",
    "hidden-selected",
    "hidden-unhide",
    "hidden-album",
    "hidden-pending",
    "hidden-op-failed",
    "hidden-loading",
    "hidden-failed",
    "hidden-empty",
    "hidden-password",
    "hidden-password-error",
];

fn hidden_item(id: i64, owner_id: i64, collection_id: i64) -> HiddenItem {
    HiddenItem {
        file: StoreFile {
            id,
            owner_id,
            title: format!("photo-{id}.jpg"),
            creation_time: 1_700_000_000_000_000 - id * 1_000_000,
            kind: match id % 4 {
                1 => "video".into(),
                3 => "livephoto".into(),
                _ => "image".into(),
            },
            width: Some(4000),
            height: Some(3000),
            visibility: "hidden".into(),
        },
        collection_id,
    }
}

fn summary(id: i64, kind: CollectionKind, name: &str) -> AlbumSummary {
    AlbumSummary {
        id,
        kind,
        name: name.into(),
        owner_id: USER_ID,
        share: Share::Owned,
        file_count: 3,
        cover: Some(id * 10),
        latest_file: Some(id * 10),
        updation_time: 1_700_000_000_000_000,
        archived: false,
        pinned: false,
        sharee_pinned: false,
        asc: false,
        sort_by: AlbumSort::Date,
    }
}

/// `Query::Albums { Hidden }` rows: the default-hidden collection first, then the two cards.
fn hidden_albums() -> Vec<AlbumSummary> {
    vec![
        summary(DEFAULT_HIDDEN, CollectionKind::Hidden, "Hidden"),
        summary(ALBUM_TRAVEL, CollectionKind::Album, "Travel"),
        summary(ALBUM_FAMILY, CollectionKind::Album, "Family"),
        summary(900, CollectionKind::Folder, "Folder"),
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

/// Drives one overview load through the real step and returns the live attempt.
fn load(screen: &mut HiddenScreen, items: Vec<HiddenItem>, albums: Vec<AlbumSummary>, next: Option<usize>) -> u64 {
    let fx = screen.update_view(HiddenViewEvent::LoadRequested);
    let attempt = match fx.as_slice() {
        [HiddenViewEffect::LoadHiddenPage { attempt, offset: 0 }] => *attempt,
        other => panic!("first load must emit one overview load, got {other:?}"),
    };
    let total = items.len() as u64;
    screen.update_view(HiddenViewEvent::Loaded {
        attempt,
        albums,
        items,
        total,
        next_offset: next,
    });
    attempt
}

fn bind_thumbs(screen: &mut HiddenScreen) {
    let ids: Vec<i64> = screen.view.content.items().iter().map(|item| item.file.id).collect();
    for id in ids {
        screen.set_thumb(id, thumb_pixels(id));
    }
    let covers: Vec<i64> = screen
        .view
        .content
        .albums()
        .iter()
        .filter_map(|album| album.cover)
        .collect();
    for id in covers {
        screen.set_thumb(id, thumb_pixels(id));
    }
}

fn ready(items: &[i64], next: Option<usize>) -> HiddenScreen {
    let mut screen = HiddenScreen::new(USER_ID);
    screen.destinations = destinations();
    screen.resized(1170.0);
    let items: Vec<HiddenItem> = items
        .iter()
        .map(|id| hidden_item(*id, USER_ID, DEFAULT_HIDDEN))
        .collect();
    load(&mut screen, items, hidden_albums(), next);
    bind_thumbs(&mut screen);
    screen
}

fn destinations() -> Vec<Destination> {
    vec![
        Destination {
            id: 21,
            name: "Camera".into(),
        },
        Destination {
            id: 22,
            name: "Family".into(),
        },
    ]
}

fn selector_of(screen: &HiddenScreen) -> u64 {
    match &screen.ops {
        crate::machine::HiddenOpsState::ChoosingDestination { selector, .. } => *selector,
        other => panic!("expected the destination selector, got {other:?}"),
    }
}

fn pending_effect(screen: &HiddenScreen) -> (u64, i64) {
    let effect = screen
        .outbox_ops
        .first()
        .unwrap_or_else(|| panic!("expected one unhide effect, got {:?}", screen.outbox_ops.len()));
    match effect {
        crate::machine::HiddenOpsEffect::UnhideFiles {
            attempt, collection, ..
        } => (*attempt, *collection),
        other => panic!("expected an unhide effect, got {other:?}"),
    }
}

fn select(screen: &mut HiddenScreen, ids: &[i64]) {
    let items: Vec<HiddenItem> = screen.view.content.items().to_vec();
    for id in ids {
        if let Some(item) = items.iter().find(|item| item.file.id == *id) {
            screen.toggle_selection(item);
        }
    }
}

/// The named hidden scene, driven through the real steps.
pub fn hidden_scene(name: &str) -> HiddenScreen {
    match name {
        "hidden" => ready(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12], None),
        "hidden-selected" => {
            let mut screen = ready(&[1, 2, 3, 4, 5, 6], None);
            select(&mut screen, &[1, 2]);
            screen
        }
        "hidden-unhide" => {
            let mut screen = ready(&[1, 2, 3, 4], None);
            select(&mut screen, &[1]);
            screen.request_unhide();
            screen
        }
        "hidden-album" => {
            let mut screen = ready(&[1, 2, 3], None);
            let fx = screen.update_view(HiddenViewEvent::OpenAlbum { id: ALBUM_TRAVEL });
            let attempt = match fx.as_slice() {
                [
                    HiddenViewEffect::LoadAlbumPage {
                        attempt,
                        collection: ALBUM_TRAVEL,
                        offset: 0,
                    },
                ] => *attempt,
                other => panic!("opening an album must emit one album load, got {other:?}"),
            };
            let items: Vec<HiddenItem> = [7, 8, 9, 10, 11, 12]
                .iter()
                .map(|id| hidden_item(*id, USER_ID, ALBUM_TRAVEL))
                .collect();
            let total = items.len() as u64;
            screen.update_view(HiddenViewEvent::AlbumLoaded {
                attempt,
                items,
                total,
                next_offset: None,
            });
            bind_thumbs(&mut screen);
            screen
        }
        "hidden-pending" | "hidden-op-failed" => {
            let mut screen = ready(&[1, 2, 3, 4], None);
            select(&mut screen, &[1]);
            screen.request_unhide();
            let selector = selector_of(&screen);
            screen.choose_destination(selector, 21);
            let (attempt, _) = pending_effect(&screen);
            if name == "hidden-op-failed" {
                screen.update_ops(crate::machine::HiddenOpsEvent::EngineReply(MutateReply::Failed {
                    attempt,
                    reason: MutateFailure::Transient,
                }));
            }
            screen
        }
        "hidden-loading" => {
            let mut screen = HiddenScreen::new(USER_ID);
            screen.resized(1170.0);
            screen
        }
        "hidden-failed" => {
            let mut screen = HiddenScreen::new(USER_ID);
            screen.resized(1170.0);
            let fx = screen.update_view(HiddenViewEvent::LoadRequested);
            let attempt = match fx.as_slice() {
                [HiddenViewEffect::LoadHiddenPage { attempt, .. }] => *attempt,
                other => panic!("first load must emit one overview load, got {other:?}"),
            };
            screen.update_view(HiddenViewEvent::Failed { attempt });
            screen
        }
        "hidden-empty" => ready(&[], None),
        "hidden-password" | "hidden-password-error" => {
            let mut screen = ready(&[1, 2, 3], None);
            screen.update_gate(HiddenGateEvent::EnterRequested {
                now_micros: NOW_MICROS,
                already_inside: false,
            });
            if name == "hidden-password-error" {
                screen.password.set_password("wrong");
                screen.submit_password();
                if let crate::machine::HiddenGateState::Prompting { attempt, .. } = screen.gate {
                    screen.update_gate(HiddenGateEvent::ReauthAnswered {
                        attempt,
                        ok: false,
                        now_micros: NOW_MICROS + 1,
                    });
                }
                assert_eq!(screen.password.hint(), HiddenPasswordHint::Incorrect);
            }
            screen
        }
        other => panic!("unknown hidden scene {other:?}"),
    }
}

/// Every scene H3 registers, for its coverage test. The overview is a grid; `hidden-album`
/// opens one hidden album's file list.
pub fn all_scenes() -> Vec<(&'static str, bool)> {
    SCENES.iter().map(|name| (*name, *name == "hidden-album")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::PageState;

    #[test]
    fn scenes_drive_the_real_overview() {
        let screen = hidden_scene("hidden");
        assert_eq!(screen.view.content.items().len(), 12);
        assert_eq!(screen.view.content.albums().len(), 3, "default-hidden is filtered");
        assert!(matches!(
            screen.view.content.items().first().map(|i| i.collection_id),
            Some(DEFAULT_HIDDEN)
        ));
    }

    #[test]
    fn album_scene_opens_the_requested_album() {
        let screen = hidden_scene("hidden-album");
        assert_eq!(
            screen.view.content.open_album().map(|album| album.id),
            Some(ALBUM_TRAVEL)
        );
        assert_eq!(screen.view.content.items().len(), 6);
    }

    #[test]
    fn selection_carries_the_viewed_collection() {
        let mut screen = ready(&[1, 2], None);
        select(&mut screen, &[1]);
        assert_eq!(screen.selection.len(), 1);
        assert_eq!(screen.selection[0].collection_id, DEFAULT_HIDDEN);
    }

    #[test]
    fn pending_scene_holds_one_unhide_effect() {
        let screen = hidden_scene("hidden-pending");
        assert!(matches!(screen.ops, crate::machine::HiddenOpsState::Pending { .. }));
        assert!(matches!(
            screen.outbox_ops.as_slice(),
            [crate::machine::HiddenOpsEffect::UnhideFiles { collection: 21, .. }]
        ));
    }

    #[test]
    fn failed_scene_stays_on_the_retryable_error() {
        let screen = hidden_scene("hidden-failed");
        assert!(matches!(
            screen.view.content,
            crate::machine::HiddenContent::Overview {
                state: PageState::FailedFirst
            }
        ));
        assert_eq!(screen.error(), Some("Couldn't load Hidden."));
    }

    #[test]
    fn every_scene_is_listed_once() {
        let mut names = std::collections::HashSet::new();
        for name in SCENES {
            assert!(names.insert(*name), "duplicate scene {name}");
            let _ = hidden_scene(name);
        }
        assert_eq!(names.len(), SCENES.len());
    }
}
