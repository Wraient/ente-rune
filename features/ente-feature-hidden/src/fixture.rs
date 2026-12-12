//! Offline Hidden scenes: fixture bodies enter through [`HiddenScreen::set_body`]; no workers,
//! files, network or credentials. Thumbnails are synthetic pixels by file id
//! (`ente_media::synthetic`). H3 registers [`SCENES`] as `--scene` names; this crate's ignored
//! `dump_scene_pngs` renders them for manual review.
//!
//! `Query::Albums { Hidden }` returns the default-hidden collection too (kind
//! [`CollectionKind::Hidden`]); [`hidden_albums`] filters it out of the card list exactly as
//! official hides the `hideFromCollectionBar` summary (`reducer.ts:968-972`).

#![forbid(unsafe_code)]

use ente_media::synthetic;
use ente_store::File as StoreFile;
use ente_sync::{AlbumSort, AlbumSummary, CollectionKind, MutateFailure, MutateReply, Share};
use rune::Pixels;

use crate::machine::{HiddenGateEvent, HiddenOpsEvent, HiddenOpsState, HiddenPasswordHint};
use crate::screen::{Destination, HiddenBody, HiddenItem, HiddenNavEffect, HiddenScreen, hidden_albums};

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
    "hidden-empty-items",
    "hidden-password",
    "hidden-password-verifying",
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

/// `Query::Albums { Hidden }` rows: the default-hidden collection first, then the cards.
pub fn hidden_album_rows() -> Vec<AlbumSummary> {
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

fn overview(items: &[i64], albums: bool) -> HiddenBody {
    HiddenBody::Overview {
        items: items
            .iter()
            .map(|id| hidden_item(*id, USER_ID, DEFAULT_HIDDEN))
            .collect(),
        total: items.len() as u64,
        albums: if albums {
            hidden_albums(&hidden_album_rows())
        } else {
            Vec::new()
        },
    }
}

fn bind_thumbs(screen: &mut HiddenScreen) {
    // Desktop grids must go through the gallery decoder, including in snapshots.
    #[cfg(test)]
    {
        let ids: Vec<i64> = screen.body.items().iter().map(|item| item.file.id).collect();
        for id in ids {
            screen.set_thumb(id, thumb_pixels(id));
        }
    }
    let covers: Vec<i64> = screen.body.albums().iter().filter_map(|album| album.cover).collect();
    for id in covers {
        screen.set_thumb(id, thumb_pixels(id));
    }
}

fn ready(body: HiddenBody) -> HiddenScreen {
    let mut screen = HiddenScreen::new(USER_ID);
    screen.destinations = destinations();
    screen.resized(1170.0);
    screen.set_body(body);
    bind_thumbs(&mut screen);
    screen
}

fn selector_of(screen: &HiddenScreen) -> u64 {
    match &screen.ops {
        HiddenOpsState::ChoosingDestination { selector, .. } => *selector,
        other => panic!("expected the destination selector, got {other:?}"),
    }
}

fn pending_effect(screen: &HiddenScreen) -> (u64, i64) {
    let Some(crate::machine::HiddenOpsEffect::UnhideFiles {
        attempt, collection, ..
    }) = screen.outbox_ops.first()
    else {
        panic!("expected one unhide effect, got {:?}", screen.outbox_ops.len());
    };
    (*attempt, *collection)
}

fn select(screen: &mut HiddenScreen, ids: &[i64]) {
    let items: Vec<HiddenItem> = screen.body.items().to_vec();
    for id in ids {
        if let Some(item) = items.iter().find(|item| item.file.id == *id) {
            screen.toggle_selection(item);
        }
    }
}

/// The named hidden scene.
pub fn hidden_scene(name: &str) -> HiddenScreen {
    match name {
        "hidden" => ready(overview(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12], true)),
        "hidden-selected" => {
            let mut screen = ready(overview(&[1, 2, 3, 4, 5, 6], true));
            select(&mut screen, &[1, 2]);
            screen
        }
        "hidden-unhide" => {
            let mut screen = ready(overview(&[1, 2, 3, 4], true));
            select(&mut screen, &[1]);
            screen.request_unhide();
            screen
        }
        "hidden-album" => {
            let album = hidden_albums(&hidden_album_rows())
                .into_iter()
                .find(|album| album.id == ALBUM_TRAVEL)
                .unwrap_or_else(|| panic!("fixture album missing"));
            let body = HiddenBody::Album {
                album,
                items: [7, 8, 9]
                    .iter()
                    .map(|id| hidden_item(*id, USER_ID, ALBUM_TRAVEL))
                    .collect(),
            };
            ready(body)
        }
        "hidden-pending" | "hidden-op-failed" => {
            let mut screen = ready(overview(&[1, 2, 3, 4], true));
            select(&mut screen, &[1]);
            screen.request_unhide();
            let selector = selector_of(&screen);
            screen.choose_destination(selector, 21);
            let (attempt, _) = pending_effect(&screen);
            if name == "hidden-op-failed" {
                screen.update_ops(HiddenOpsEvent::EngineReply(MutateReply::Failed {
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
        "hidden-failed" => ready(HiddenBody::Failed {
            message: "Couldn't load Hidden.",
        }),
        "hidden-empty" => ready(overview(&[], false)),
        "hidden-empty-items" => ready(overview(&[], true)),
        "hidden-password" | "hidden-password-verifying" | "hidden-password-error" => {
            let mut screen = ready(overview(&[1, 2, 3], true));
            screen.update_gate(HiddenGateEvent::EnterRequested {
                now_micros: NOW_MICROS,
                already_inside: false,
            });
            if name == "hidden-password-verifying" {
                screen.password.set_password("correct horse battery staple");
                screen.submit_password();
            }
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

/// Every scene H3 registers, for its coverage test; the last flag marks the album body.
pub fn all_scenes() -> Vec<(&'static str, bool)> {
    SCENES.iter().map(|name| (*name, *name == "hidden-album")).collect()
}

/// Scene-open intents a fixture can assert without a shell.
pub fn nav_name(effect: HiddenNavEffect) -> &'static str {
    match effect {
        HiddenNavEffect::OpenAlbum { .. } => "open-album",
        HiddenNavEffect::Back => "back",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scenes_drive_the_real_bodies() {
        let screen = hidden_scene("hidden");
        assert_eq!(screen.body.items().len(), 12);
        assert_eq!(screen.body.albums().len(), 3, "default-hidden is filtered");
        assert!(matches!(
            screen.body.items().first().map(|i| i.collection_id),
            Some(DEFAULT_HIDDEN)
        ));
    }

    #[test]
    fn album_scene_opens_the_requested_album() {
        let screen = hidden_scene("hidden-album");
        assert_eq!(screen.body.open_album().map(|album| album.id), Some(ALBUM_TRAVEL));
        assert_eq!(screen.body.items().len(), 3);
    }

    #[test]
    fn selection_carries_the_viewed_collection() {
        let mut screen = ready(overview(&[1, 2], false));
        select(&mut screen, &[1]);
        assert_eq!(screen.selection.len(), 1);
        assert_eq!(screen.selection[0].collection_id, DEFAULT_HIDDEN);
    }

    #[test]
    fn pending_scene_holds_one_unhide_effect() {
        let screen = hidden_scene("hidden-pending");
        assert!(matches!(screen.ops, HiddenOpsState::Pending { .. }));
        assert!(matches!(
            screen.outbox_ops.as_slice(),
            [crate::machine::HiddenOpsEffect::UnhideFiles { collection: 21, .. }]
        ));
    }

    #[test]
    fn failed_scene_stays_on_the_retryable_error() {
        let screen = hidden_scene("hidden-failed");
        assert!(matches!(screen.body, HiddenBody::Failed { .. }));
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
