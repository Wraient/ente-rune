use super::*;

#[test]
fn committed_removal_survives_following_stage_failure() {
    let mut m = super::tests::engine_model();
    step(&mut m, super::tests::signed_in());
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::Timeline(vec![super::tests::file(7, 1)])),
    );
    step(
        &mut m,
        GalleryEvent::Resized {
            width: 1063.0,
            scale: 1.0,
        },
    );
    step(&mut m, GalleryEvent::VisibleRows(0..5));
    let generation = m.tiles.generation();
    let stale = step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::FilesRemoved {
            generation: generation + 1,
            files: ente_sync::RemovedFiles::Ids(vec![7]),
        }),
    );
    assert!(stale.is_empty());
    assert_eq!(m.items.len(), 1);
    let fx = step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::FilesRemoved {
            generation,
            files: ente_sync::RemovedFiles::Ids(vec![7]),
        }),
    );
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::Error {
            operation: ente_sync::Operation::Sync,
            message: "following stage failed".into(),
        }),
    );
    assert!(m.items.is_empty(), "committed removal must survive degraded sync");
    assert!(m.tiles.get(&7).is_none());
    assert!(
        fx.iter().any(
            |f| matches!(f, GalleryEffect::CancelThumbnails { requests, .. } if requests.iter().any(|r| r.id == 7))
        )
    );
    for _ in 0..1000 {
        assert!(
            step(
                &mut m,
                GalleryEvent::Engine(EngineEvent::FilesRemoved {
                    generation,
                    files: ente_sync::RemovedFiles::Ids(vec![7])
                })
            )
            .is_empty()
        );
    }
}

#[test]
fn a_removal_after_a_queued_timeline_page_is_not_coalesced_across_it() {
    let mut m = super::tests::engine_model();
    step(&mut m, super::tests::signed_in());
    let generation = m.tiles.generation();
    // The page was read after 11's commit (it no longer contains 11) but before 22's.
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::FilesRemoved {
            generation,
            files: ente_sync::RemovedFiles::Ids(vec![11]),
        }),
    );
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::Timeline(vec![super::tests::file(22, 20)])),
    );
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::FilesRemoved {
            generation,
            files: ente_sync::RemovedFiles::Ids(vec![22]),
        }),
    );
    assert!(
        m.items.is_empty(),
        "a removal coalesced across the page would let the page resurrect 22: {:?}",
        m.items.iter().map(|item| item.id).collect::<Vec<_>>()
    );
}

#[test]
fn a_restore_reinserts_the_tombstoned_item_before_a_failed_reload() {
    let mut m = super::tests::engine_model();
    step(&mut m, super::tests::signed_in());
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::Timeline(vec![
            super::tests::file(1, 100),
            super::tests::file(2, 50),
        ])),
    );
    step(
        &mut m,
        GalleryEvent::Resized {
            width: 1063.0,
            scale: 1.0,
        },
    );
    step(&mut m, GalleryEvent::VisibleRows(0..5));
    let generation = m.tiles.generation();
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::FilesRemoved {
            generation,
            files: ente_sync::RemovedFiles::Ids(vec![1]),
        }),
    );
    assert_eq!(m.items.iter().map(|item| item.id).collect::<Vec<_>>(), [2]);
    assert_eq!(m.tombstones.len(), 1);
    // A later stage adds file 1 to another album; its destination sorts after the source.
    let fx = step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::FilesRestored {
            generation,
            ids: vec![1],
        }),
    );
    assert_eq!(m.items.iter().map(|item| item.id).collect::<Vec<_>>(), [1, 2]);
    assert_eq!(m.tombstones.len(), 0);
    assert!(
        fx.iter().any(
            |e| matches!(e, GalleryEffect::RequestThumbnails { requests, .. } if requests.iter().any(|r| r.id == 1))
        ),
        "a restored visible tile is fetched again"
    );
    // SyncDone starts the reload (tombstones survive it); its failure must not hide file 1 again.
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::SyncDone(ente_store::Counts {
            collections: 1,
            files: 2,
            trash: 0,
        })),
    );
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::Error {
            operation: ente_sync::Operation::Timeline,
            message: "reload failed".into(),
        }),
    );
    assert!(matches!(
        m.feed,
        FeedState::Failed {
            phase: FailedPhase::SyncedTimeline,
            ..
        }
    ));
    assert_eq!(m.items.iter().map(|item| item.id).collect::<Vec<_>>(), [1, 2]);
}

#[test]
fn a_restore_reinserts_a_file_pruned_from_buffered_pages() {
    let mut m = super::tests::engine_model();
    step(&mut m, super::tests::signed_in());
    let first = (1..=PAGE as i64)
        .map(|id| super::tests::file(id, 10_000 - id))
        .collect::<Vec<_>>();
    step(&mut m, GalleryEvent::Engine(EngineEvent::Timeline(first)));
    let generation = m.tiles.generation();
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::FilesRemoved {
            generation,
            files: ente_sync::RemovedFiles::Ids(vec![500]),
        }),
    );
    assert!(matches!(&m.feed, FeedState::Loading { offset, pages, .. } if *offset == PAGE && pages.len() == PAGE - 1));
    // The restore arrives while the buffered load is still in flight; the buffered page must
    // get the entry back or the completed load would omit it.
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::FilesRestored {
            generation,
            ids: vec![500],
        }),
    );
    assert!(matches!(&m.feed, FeedState::Loading { offset, pages, .. } if *offset == PAGE && pages.len() == PAGE));
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::Timeline(vec![super::tests::file(1001, 0)])),
    );
    assert_eq!(m.items.len(), PAGE + 1);
    assert_eq!(
        m.items.iter().position(|item| item.id == 500),
        Some(PAGE / 2 - 1),
        "the restored entry kept its timeline position"
    );
}

#[test]
fn a_whole_pruned_page_restores_before_the_final_page() {
    let mut m = super::tests::engine_model();
    step(&mut m, super::tests::signed_in());
    let files = (1..=PAGE as i64)
        .map(|id| super::tests::file(id, 10_000 - id))
        .collect::<Vec<_>>();
    step(&mut m, GalleryEvent::Engine(EngineEvent::Timeline(files)));
    let generation = m.tiles.generation();
    let ids = (1..=PAGE as i64).collect::<Vec<_>>();
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::FilesRemoved {
            generation,
            files: ente_sync::RemovedFiles::Ids(ids.clone()),
        }),
    );
    assert!(
        matches!(&m.feed, FeedState::Loading { offset: PAGE, pages, prefix_end: Some(_), .. } if pages.is_empty()),
        "the whole page is pruned but its boundary is remembered"
    );
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::FilesRestored { generation, ids }),
    );
    assert!(
        matches!(&m.feed, FeedState::Loading { offset: PAGE, pages, .. } if pages.len() == PAGE),
        "the restored page is back in the buffer"
    );
    step(&mut m, GalleryEvent::Engine(EngineEvent::Timeline(vec![])));
    assert_eq!(m.items.len(), PAGE, "the final page replaced the restored buffer");
    assert_eq!(m.items.first().map(|item| item.id), Some(1));
    assert_eq!(m.items.last().map(|item| item.id), Some(PAGE as i64));
}

#[test]
fn a_restore_outside_the_buffered_prefix_waits_for_pagination() {
    let mut m = super::tests::engine_model();
    step(&mut m, super::tests::signed_in());
    for page in 0..3 {
        let files = ((page * 1000 + 1)..=((page + 1) * 1000))
            .map(|id| super::tests::file(id, 10_000 - id))
            .collect::<Vec<_>>();
        step(&mut m, GalleryEvent::Engine(EngineEvent::Timeline(files)));
    }
    step(&mut m, GalleryEvent::Engine(EngineEvent::Timeline(vec![])));
    assert_eq!(m.items.len(), 3000);
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::SyncDone(ente_store::Counts {
            collections: 1,
            files: 3000,
            trash: 0,
        })),
    );
    let buffered = (1..=1000)
        .map(|id| super::tests::file(id, 10_000 - id))
        .collect::<Vec<_>>();
    step(&mut m, GalleryEvent::Engine(EngineEvent::Timeline(buffered)));
    let generation = m.tiles.generation();
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::FilesRemoved {
            generation,
            files: ente_sync::RemovedFiles::Ids(vec![2500]),
        }),
    );
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::FilesRestored {
            generation,
            ids: vec![2500],
        }),
    );
    assert!(
        m.items.iter().any(|item| item.id == 2500),
        "the displayed item returned"
    );
    assert!(
        matches!(&m.feed, FeedState::Loading { offset: 1000, pages, .. }
            if pages.len() == 1000 && !pages.iter().any(|item| item.id == 2500)),
        "an unread suffix item must stay out of the sorted buffered prefix"
    );
}

#[test]
fn restored_items_reinsert_in_timeline_order() {
    let mut m = super::tests::engine_model();
    step(&mut m, super::tests::signed_in());
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::Timeline(vec![
            super::tests::file(3, 300),
            super::tests::file(2, 200),
            super::tests::file(1, 100),
        ])),
    );
    let generation = m.tiles.generation();
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::FilesRemoved {
            generation,
            files: ente_sync::RemovedFiles::Ids(vec![3, 1]),
        }),
    );
    assert_eq!(m.items.iter().map(|item| item.id).collect::<Vec<_>>(), [2]);
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::FilesRestored {
            generation,
            ids: vec![1, 3],
        }),
    );
    assert_eq!(m.items.iter().map(|item| item.id).collect::<Vec<_>>(), [3, 2, 1]);
}

#[test]
fn sync_done_keeps_tombstones_until_the_reload_completes() {
    let mut m = super::tests::engine_model();
    step(&mut m, super::tests::signed_in());
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::Timeline(vec![super::tests::file(1, 100)])),
    );
    let generation = m.tiles.generation();
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::FilesRemoved {
            generation,
            files: ente_sync::RemovedFiles::Ids(vec![1]),
        }),
    );
    assert_eq!(m.tombstones.len(), 1);
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::SyncDone(ente_store::Counts {
            collections: 1,
            files: 1,
            trash: 0,
        })),
    );
    assert_eq!(
        m.tombstones.len(),
        1,
        "tombstones survive SyncDone so a later sync's restore still finds them"
    );
    // The SyncDone reload owns the final list: completing it retires the tombstones.
    step(&mut m, GalleryEvent::Engine(EngineEvent::Timeline(vec![])));
    assert_eq!(m.tombstones.len(), 0, "the completed reload retires tombstones");
}

/// PR #185 cross-model Major: file 1 left All before this session, so no
/// tombstone exists for `FilesRestored` to re-insert. The shell's explicit
/// reload is the only way back; until it completes the shown items (and so
/// the scroll anchor) stay put.
#[test]
fn reload_timeline_from_live_brings_back_a_photo_trashed_before_the_session() {
    let mut m = super::tests::engine_model();
    // Before sign-in the request is a no-op.
    assert!(step(&mut m, GalleryEvent::ReloadTimeline).is_empty());
    assert_eq!(m.feed, FeedState::Connecting);

    step(&mut m, super::tests::signed_in());
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::Timeline(vec![super::tests::file(2, 50)])),
    );
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::SyncDone(ente_store::Counts {
            collections: 1,
            files: 1,
            trash: 1,
        })),
    );
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::Timeline(vec![super::tests::file(2, 50)])),
    );
    assert_eq!(m.feed, FeedState::Live);
    assert_eq!(m.items.iter().map(|i| i.id).collect::<Vec<_>>(), [2]);
    assert_eq!(m.tombstones.len(), 0, "file 1 was never tombstoned in this session");
    // The restore's FilesRestored arrives and finds nothing to re-insert.
    let generation = m.tiles.generation();
    assert!(
        step(
            &mut m,
            GalleryEvent::Engine(EngineEvent::FilesRestored {
                generation,
                ids: vec![1],
            })
        )
        .is_empty()
    );
    assert_eq!(m.items.iter().map(|i| i.id).collect::<Vec<_>>(), [2]);

    let fx = step(&mut m, GalleryEvent::ReloadTimeline);
    assert!(
        matches!(
            &m.feed,
            FeedState::Loading {
                purpose: Purpose::Synced,
                offset: 0,
                ..
            }
        ),
        "reload starts a synced timeline load: {:?}",
        m.feed
    );
    assert!(
        fx.iter()
            .any(|e| matches!(e, GalleryEffect::LoadTimeline { offset: 0 })),
        "the reload reads the timeline from offset 0: {fx:?}"
    );
    assert_eq!(
        m.items.iter().map(|i| i.id).collect::<Vec<_>>(),
        [2],
        "shown items stay until the reload completes"
    );
    // A second request while loading changes nothing and emits no second load.
    assert!(step(&mut m, GalleryEvent::ReloadTimeline).is_empty());

    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::Timeline(vec![
            super::tests::file(1, 100),
            super::tests::file(2, 50),
        ])),
    );
    assert_eq!(m.feed, FeedState::Live);
    assert_eq!(
        m.items.iter().map(|i| i.id).collect::<Vec<_>>(),
        [1, 2],
        "the restored photo is back in All"
    );
}

#[test]
fn pruning_pages_keeps_the_requested_offset() {
    let mut m = super::tests::engine_model();
    step(&mut m, super::tests::signed_in());
    let first = (1..=PAGE as i64)
        .map(|id| super::tests::file(id, 10_000 - id))
        .collect::<Vec<_>>();
    let fx = step(&mut m, GalleryEvent::Engine(EngineEvent::Timeline(first)));
    assert!(matches!(&m.feed, FeedState::Loading { offset: PAGE, pages, .. } if pages.len() == PAGE));
    assert!(matches!(fx[..], [GalleryEffect::LoadTimeline { offset: PAGE }]));
    let generation = m.tiles.generation();
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::FilesRemoved {
            generation,
            files: ente_sync::RemovedFiles::Ids(vec![500]),
        }),
    );
    assert!(
        matches!(&m.feed, FeedState::Loading { offset, pages, .. } if *offset == PAGE && pages.len() == PAGE - 1),
        "pruning keeps the requested offset while the buffer shrinks"
    );
    let second = ((PAGE as i64 + 1)..=(PAGE as i64 * 2))
        .map(|id| super::tests::file(id, 20_000 - id))
        .collect::<Vec<_>>();
    let fx = step(&mut m, GalleryEvent::Engine(EngineEvent::Timeline(second)));
    assert!(
        matches!(&m.feed, FeedState::Loading { offset, pages, .. } if *offset == PAGE * 2 && pages.len() == PAGE * 2 - 1)
    );
    assert!(matches!(fx[..], [GalleryEffect::LoadTimeline { offset }] if offset == PAGE * 2));
}

#[test]
fn pending_removal_after_sign_out_is_silent() {
    let mut m = super::tests::engine_model();
    step(&mut m, super::tests::signed_in());
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::Timeline(vec![super::tests::file(7, 1)])),
    );
    let stale = m.tiles.generation();
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::AuthChanged(AuthState::SignedOut)),
    );
    // Sign back in with item 7 present at the new generation: the queued removal belongs to
    // the retired generation and must not delete the new item.
    step(&mut m, super::tests::signed_in());
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::Timeline(vec![super::tests::file(7, 1)])),
    );
    assert_eq!(m.items.len(), 1);
    assert!(m.tiles.generation() > stale);
    assert!(
        step(
            &mut m,
            GalleryEvent::Engine(EngineEvent::FilesRemoved {
                generation: stale,
                files: ente_sync::RemovedFiles::Ids(vec![7]),
            })
        )
        .is_empty()
    );
    assert_eq!(m.items.len(), 1, "a stale-generation removal was applied");
    // The same notification at the live generation must still work: proves this test fails
    // if the whole `FilesRemoved` arm is removed, not only if its generation guard is.
    let current = m.tiles.generation();
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::FilesRemoved {
            generation: current,
            files: ente_sync::RemovedFiles::Ids(vec![7]),
        }),
    );
    assert!(m.items.is_empty());
    assert_eq!(m.feed, FeedState::Syncing);
}

#[test]
fn tombstones_are_bounded_and_reset_with_the_generation() {
    let today = crate::fixture::calendar().today();
    let item = |id: i64| Item {
        id,
        owner_id: 0,
        creation_time: id,
        day: today,
        kind: crate::FileKind::Image,
    };
    let mut removed = RemovedItems::new();
    removed.remember(2, (0..TOMBSTONE_BUDGET as i64 + 5).map(item));
    assert_eq!(removed.len(), TOMBSTONE_BUDGET);
    assert!(removed.take(3, &[0]).is_empty(), "a generation change drops tombstones");
    assert_eq!(removed.len(), 0);
    removed.remember(4, [item(1)]);
    assert_eq!(removed.take(4, &[1]).len(), 1);
}

#[test]
fn removal_overflow_keeps_gallery_until_successful_reload() {
    let mut m = super::tests::engine_model();
    step(&mut m, super::tests::signed_in());
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::Timeline(vec![
            super::tests::file(7, 1),
            super::tests::file(8, 2),
        ])),
    );
    let generation = m.tiles.generation();
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::FilesRemoved {
            generation,
            files: ente_sync::RemovedFiles::Overflowed,
        }),
    );
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::Error {
            operation: ente_sync::Operation::Sync,
            message: "next stage failed".into(),
        }),
    );
    assert_eq!(m.items.len(), 2);
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::SyncDone(ente_store::Counts {
            collections: 1,
            files: 1,
            trash: 0,
        })),
    );
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::Timeline(vec![super::tests::file(8, 2)])),
    );
    assert_eq!(m.items.iter().map(|i| i.id).collect::<Vec<_>>(), [8]);
}

#[test]
fn timeline_reload_leaves_section_requests_alive_until_scroll_cancels_them() {
    let mut m = super::tests::engine_model();
    step(&mut m, super::tests::signed_in());
    step(
        &mut m,
        GalleryEvent::Resized {
            width: 1063.0,
            scale: 1.0,
        },
    );
    step(&mut m, GalleryEvent::VisibleRows(0..3));
    let section = |id| GalleryEvent::SectionRows {
        ids: vec![id],
        target_px: 192,
    };
    let fx = step(&mut m, section(42));
    let (request, generation) = fx
        .iter()
        .find_map(|effect| match effect {
            GalleryEffect::RequestThumbnails { requests, generation } => Some((requests[0], *generation)),
            _ => None,
        })
        .expect("visible section file requests the engine");
    assert_eq!(request.id, 42);
    step(
        &mut m,
        GalleryEvent::Engine(EngineEvent::Timeline(vec![super::tests::file(7, 1)])),
    );
    assert_eq!(m.tiles.window, [42]);
    for _ in 0..1000 {
        assert!(step(&mut m, section(42)).is_empty());
    }
    let fx = step(&mut m, section(43));
    assert!(fx.iter().any(|effect| matches!(effect,
        GalleryEffect::CancelThumbnails { requests, .. } if requests == &[request])));
    let stale = GalleryEvent::Engine(EngineEvent::ThumbnailReady {
        id: 42,
        generation,
        token: request.token,
        jpeg: vec![1],
        owner: ente_sync::ThumbOwner::default(),
    });
    assert!(step(&mut m, stale).is_empty());
    assert_eq!(m.tiles.window, [43]);
    assert!(m.tiles.next_wake().is_none());
}
