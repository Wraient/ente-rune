//! A sync that commits while the feed is `Live` refreshes All: uploaded photos (and
//! remote changes carried by any later sync) appear in the open window without a
//! restart. Regression for the 2026-12-11 report: uploads landed server-side, the
//! dialog said "3 uploaded", and All kept its old count until quit and relaunch.

use super::tests::{engine_model, file, signed_in};
use super::*;

fn counts() -> ente_store::Counts {
    ente_store::Counts {
        collections: 1,
        files: 3,
        trash: 0,
    }
}

fn sync_done() -> GalleryEvent {
    GalleryEvent::Engine(EngineEvent::SyncDone(counts()))
}

/// Drives an engine model to `Live` showing `ids` (newest first).
fn live_model(ids: &[i64]) -> Model {
    let mut m = engine_model();
    step(&mut m, signed_in());
    let files: Vec<ente_store::File> = ids
        .iter()
        .enumerate()
        .map(|(i, id)| file(*id, 1_000 - i as i64 * 10))
        .collect();
    step(&mut m, GalleryEvent::Engine(EngineEvent::Timeline(files)));
    // Cached load completes into Syncing; its SyncDone starts the synced load.
    step(&mut m, sync_done());
    let files: Vec<ente_store::File> = ids
        .iter()
        .enumerate()
        .map(|(i, id)| file(*id, 1_000 - i as i64 * 10))
        .collect();
    step(&mut m, GalleryEvent::Engine(EngineEvent::Timeline(files)));
    assert_eq!(m.feed, FeedState::Live);
    m
}

#[test]
fn sync_done_while_live_reloads_and_the_new_file_appears() {
    let mut m = live_model(&[2, 1]);
    let fx = step(&mut m, sync_done());
    assert!(
        matches!(
            &m.feed,
            FeedState::Loading {
                purpose: Purpose::Synced,
                offset: 0,
                ..
            }
        ),
        "a committing sync reloads a Live feed: {:?}",
        m.feed
    );
    assert!(
        fx.iter()
            .any(|e| matches!(e, GalleryEffect::LoadTimeline { offset: 0 })),
        "the reload reads the timeline from offset 0: {fx:?}"
    );
    assert_eq!(
        m.items.iter().map(|i| i.id).collect::<Vec<_>>(),
        [2, 1],
        "shown items stay until the reload completes, so the scroll anchor holds"
    );

    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::Timeline(vec![
            file(3, 1_010),
            file(2, 1_000),
            file(1, 990),
        ])),
    );
    assert_eq!(m.feed, FeedState::Live);
    assert_eq!(
        m.items.iter().map(|i| i.id).collect::<Vec<_>>(),
        [3, 2, 1],
        "the newly synced photo is in All in the same session"
    );
}

#[test]
fn sync_done_during_a_synced_reload_reloads_again_after_it_completes() {
    let mut m = live_model(&[2, 1]);
    step(&mut m, sync_done());
    // A full first page buffers 1000 rows and asks for the next offset.
    let page: Vec<ente_store::File> = (0..PAGE as i64).map(|i| file(5_000 - i, 2_000 - i)).collect();
    step(&mut m, GalleryEvent::Engine(EngineEvent::Timeline(page)));
    assert!(
        matches!(&m.feed, FeedState::Loading { purpose: Purpose::Synced, offset, pages, .. } if *offset == PAGE && pages.len() == PAGE)
    );

    // A second sync commits while the reload is still paging. The load is marked
    // SyncedAgain, not restarted: its buffered pages and the single outstanding
    // page request stay paired, so the old short tail below cannot be accepted
    // into a replacement load as its first page.
    let fx = step(&mut m, sync_done());
    assert!(fx.is_empty(), "marking SyncedAgain emits nothing: {fx:?}");
    // The shell's post-restore ReloadTimeline coalesces the same way: while a
    // load (and its single outstanding page) is in flight it changes nothing.
    assert!(step(&mut m, GalleryEvent::ReloadTimeline).is_empty());
    assert!(
        matches!(&m.feed, FeedState::Loading { purpose: Purpose::SyncedAgain, offset, pages, .. } if *offset == PAGE && pages.len() == PAGE)
    );

    // The old load's short tail completes it — but the feed does not settle Live
    // on that pre-commit list; the follow-up load starts at offset 0 instead.
    let fx = step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::Timeline(vec![file(4_000, 1_500)])),
    );
    assert!(
        matches!(
            &m.feed,
            FeedState::Loading {
                purpose: Purpose::Synced,
                offset: 0,
                pages,
                ..
            } if pages.is_empty()
        ),
        "completion of a SyncedAgain load starts the follow-up load: {:?}",
        m.feed
    );
    assert!(
        fx.iter()
            .any(|e| matches!(e, GalleryEffect::LoadTimeline { offset: 0 })),
        "the follow-up load re-reads from offset 0: {fx:?}"
    );
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::Timeline(vec![file(9, 3_000), file(8, 2_900)])),
    );
    assert_eq!(m.feed, FeedState::Live);
    assert_eq!(m.items.iter().map(|i| i.id).collect::<Vec<_>>(), [9, 8]);
}

#[test]
fn sync_done_recovers_a_failed_synced_timeline_load() {
    let mut m = live_model(&[2, 1]);
    step(&mut m, sync_done());
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::Error {
            operation: ente_sync::Operation::Timeline,
            message: "db locked".into(),
        }),
    );
    assert!(matches!(
        m.feed,
        FeedState::Failed {
            phase: FailedPhase::SyncedTimeline,
            ..
        }
    ));
    let fx = step(&mut m, sync_done());
    assert!(matches!(
        m.feed,
        FeedState::Loading {
            purpose: Purpose::Synced,
            ..
        }
    ));
    assert!(
        fx.iter()
            .any(|e| matches!(e, GalleryEffect::LoadTimeline { offset: 0 }))
    );
}

#[test]
fn sync_done_is_a_noop_where_no_reload_is_owed() {
    // Connecting: nothing signed in, nothing to refresh.
    let mut m = engine_model();
    assert!(step(&mut m, sync_done()).is_empty());
    assert_eq!(m.feed, FeedState::Connecting);

    // SignedOut.
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::AuthChanged(AuthState::SignedOut)),
    );
    assert!(step(&mut m, sync_done()).is_empty());
    assert_eq!(m.feed, FeedState::SignedOut);

    // Loading the cached timeline: its completion starts the sync whose SyncDone
    // reloads, so this one must not double the read.
    let mut m = engine_model();
    step(&mut m, signed_in());
    assert!(matches!(
        m.feed,
        FeedState::Loading {
            purpose: Purpose::Cached,
            ..
        }
    ));
    assert!(step(&mut m, sync_done()).is_empty(), "cached load owns the next sync");
    assert!(matches!(
        m.feed,
        FeedState::Loading {
            purpose: Purpose::Cached,
            ..
        }
    ));

    // Failed before any sync ran (connect phase): a SyncDone cannot be owed here.
    let mut m = engine_model();
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::Error {
            operation: ente_sync::Operation::Engine,
            message: "worker lost".into(),
        }),
    );
    assert!(matches!(
        m.feed,
        FeedState::Failed {
            phase: FailedPhase::Connect,
            ..
        }
    ));
    assert!(step(&mut m, sync_done()).is_empty());
}

#[test]
fn sync_done_never_reloads_a_fixture_library() {
    // The fixture grid is synthetic, not the replica: an engine sync event must not
    // replace it with a (failing or empty) timeline read.
    let calendar = crate::fixture::calendar();
    let items = crate::fixture::library(3, &calendar);
    let mut m = Model::new(Source::Fixture, calendar, items);
    assert_eq!(m.feed, FeedState::Live);
    let fx = step(&mut m, sync_done());
    assert!(fx.is_empty(), "fixture Live ignores SyncDone: {fx:?}");
    assert_eq!(m.feed, FeedState::Live);
    assert_eq!(m.items.len(), 3);
}

#[test]
fn repeated_sync_done_cycles_stay_quiet_and_never_sync() {
    // Drive-to-silence: a Live feed fed SyncDone + the completing page over and over
    // must settle Live after each cycle and never emit a Sync effect (the reload
    // reads the replica; it does not start another sync, so no loop can form).
    let mut m = live_model(&[2, 1]);
    for _ in 0..1_000 {
        let fx = step(&mut m, sync_done());
        assert!(
            !fx.iter().any(|e| matches!(e, GalleryEffect::Sync { .. })),
            "a reload never starts a sync: {fx:?}"
        );
        step(
            &mut m,
            GalleryEvent::Engine(EngineEvent::Timeline(vec![
                file(3, 1_010),
                file(2, 1_000),
                file(1, 990),
            ])),
        );
        assert_eq!(m.feed, FeedState::Live);
    }
    assert_eq!(m.items.iter().map(|i| i.id).collect::<Vec<_>>(), [3, 2, 1]);
    // And a SyncDone during the cached load stays a no-op at any repetition count.
    let mut m = engine_model();
    step(&mut m, signed_in());
    for _ in 0..1_000 {
        assert!(step(&mut m, sync_done()).is_empty());
    }
    assert!(matches!(
        m.feed,
        FeedState::Loading {
            purpose: Purpose::Cached,
            ..
        }
    ));
}

/// Issue #189: an unchanged sync (the periodic/focus pull found nothing new)
/// must never reload a settled feed, at any repetition count — but the
/// initial sync still settles through it, and a failed synced load retries.
#[test]
fn sync_unchanged_settles_initial_sync_but_never_reloads_live() {
    fn unchanged() -> GalleryEvent {
        GalleryEvent::Engine(EngineEvent::SyncUnchanged(counts()))
    }

    // Live: drive-to-silence. No effects, no state change, items intact.
    let mut m = live_model(&[2, 1]);
    for _ in 0..1_000 {
        assert!(
            step(&mut m, unchanged()).is_empty(),
            "unchanged sync on Live emits nothing"
        );
        assert_eq!(m.feed, FeedState::Live);
    }
    assert_eq!(m.items.iter().map(|i| i.id).collect::<Vec<_>>(), [2, 1]);

    // Syncing (initial sync found nothing new on a current replica): settles
    // into the synced load exactly like SyncDone.
    let mut m = engine_model();
    step(&mut m, signed_in());
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::Timeline(vec![file(2, 1_000), file(1, 990)])),
    );
    assert_eq!(m.feed, FeedState::Syncing);
    let fx = step(&mut m, unchanged());
    assert!(
        matches!(
            &m.feed,
            FeedState::Loading {
                purpose: Purpose::Synced,
                ..
            }
        ),
        "unchanged settles Syncing into the synced load: {:?}",
        m.feed
    );
    assert!(
        fx.iter()
            .any(|e| matches!(e, GalleryEffect::LoadTimeline { offset: 0 })),
        "{fx:?}"
    );

    // Failed synced-timeline load: an unchanged settle retries it.
    let mut m = live_model(&[2, 1]);
    step(&mut m, sync_done());
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::Error {
            operation: ente_sync::Operation::Timeline,
            message: "db locked".into(),
        }),
    );
    assert!(matches!(
        m.feed,
        FeedState::Failed {
            phase: FailedPhase::SyncedTimeline,
            ..
        }
    ));
    let fx = step(&mut m, unchanged());
    assert!(matches!(
        m.feed,
        FeedState::Loading {
            purpose: Purpose::Synced,
            ..
        }
    ));
    assert!(
        fx.iter()
            .any(|e| matches!(e, GalleryEffect::LoadTimeline { offset: 0 }))
    );
}
