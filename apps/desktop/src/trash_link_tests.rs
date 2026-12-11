//! Link-machine pins for slice T4 wiring; expanded with the journey slice tests.

use super::trash_link::{
    ARCHIVE_PAGE, LinkEvent, LinkState, MutateTarget, entered_on_mount, fire_gallery_reload_if_ready, link_step,
    on_mutate, on_sync_done, scenes,
};
use crate::{Section, State};
use ente_feature_gallery::machine::{FailedPhase, FeedState};
use ente_feature_trash::fixture;
use ente_feature_trash::machine::{FileOpsState, PendingOp};
use ente_sync::{LibraryVisibility, MAX_PAGE_BYTES, MutateFailure, MutateReply, MutateRequest};
use std::collections::VecDeque;

#[test]
fn archive_page_worst_case_fits_the_byte_cap() {
    let worst = ARCHIVE_PAGE * (std::mem::size_of::<ente_store::File>() + 512);
    assert!(worst <= MAX_PAGE_BYTES, "worst case {worst} over cap {MAX_PAGE_BYTES}");
    const { assert!(ARCHIVE_PAGE < ente_sync::MAX_QUERY_PAGE) }
}

#[test]
fn serializer_sends_one_then_releases_in_order() {
    let mut state = LinkState::Idle;
    let mut queue = VecDeque::new();
    let first = MutateRequest::MoveToTrash {
        attempt: 1,
        files: vec![1],
    };
    let second = MutateRequest::EmptyTrash {
        attempt: 1,
        last_updated_at: 9,
    };
    let sent = link_step(
        &mut state,
        &mut queue,
        LinkEvent::Submit {
            target: MutateTarget::GalleryOps,
            request: first.clone(),
        },
    );
    assert_eq!(sent, vec![first]);
    let sent = link_step(
        &mut state,
        &mut queue,
        LinkEvent::Submit {
            target: MutateTarget::TrashView,
            request: second.clone(),
        },
    );
    assert!(sent.is_empty(), "second waits while first is in flight");
    // A stale reply (wrong attempt) releases nothing.
    let sent = link_step(&mut state, &mut queue, LinkEvent::Reply { attempt: 99 });
    assert!(sent.is_empty());
    assert_eq!(
        state,
        LinkState::InFlight {
            target: MutateTarget::GalleryOps,
            attempt: 1
        }
    );
    let sent = link_step(&mut state, &mut queue, LinkEvent::Reply { attempt: 1 });
    assert_eq!(sent, vec![second]);
    let sent = link_step(&mut state, &mut queue, LinkEvent::Reply { attempt: 1 });
    assert!(sent.is_empty());
    assert_eq!(state, LinkState::Idle);
}

#[test]
fn entered_on_mount_fires_once_per_entry() {
    use super::trash_link::PagedScreen;
    let (now, entered) = entered_on_mount(super::trash_link::Entered::Elsewhere, Section::Trash);
    assert_eq!(entered, Some(PagedScreen::Trash));
    assert_eq!(now, super::trash_link::Entered::Trash);
    let (_, again) = entered_on_mount(now, Section::Trash);
    assert_eq!(again, None, "staying put does not reload");
    let (_, back) = entered_on_mount(now, Section::Photos);
    assert_eq!(back, None);
    let (_, archive) = entered_on_mount(super::trash_link::Entered::Trash, Section::Archive);
    assert_eq!(archive, Some(PagedScreen::Archive));
}

fn pending(attempt: u64, op: PendingOp) -> FileOpsState {
    FileOpsState::Pending {
        attempt,
        op,
        next_attempt: attempt + 1,
    }
}

/// PR #185 cross-model Major, shell half: a successful restore arms the
/// reload, and the next `SyncDone` fires it. This unit state has no engine
/// linked, so the issued timeline load is refused into the synced-timeline
/// failure — the transition out of `Live` is what is pinned here; the reload
/// completing with the restored photo is pinned end-to-end by the restart
/// journey (`restore_after_restart_returns_photo_to_all`) and in the gallery
/// machine test. Without the flag this feed stays `Live`.
#[test]
fn restored_reply_reloads_gallery_on_sync_done() {
    let mut s = State::default();
    assert_eq!(s.gallery.model.feed, FeedState::Live);
    s.trash.ops = pending(
        1,
        PendingOp::Restore {
            files: vec![101],
            destination: 42,
        },
    );
    s.trash_link.test_arm_in_flight(MutateTarget::TrashOps, 1);
    assert!(on_mutate(
        &mut s,
        MutateReply::Restored {
            attempt: 1,
            collection: 42
        }
    ));
    assert_eq!(
        s.gallery.model.feed,
        FeedState::Live,
        "reload waits for the reconcile sync"
    );
    on_sync_done(&mut s);
    assert!(
        matches!(
            s.gallery.model.feed,
            FeedState::Failed {
                phase: FailedPhase::SyncedTimeline,
                ..
            }
        ),
        "the reload fired (its load is refused only because this state has no engine): {:?}",
        s.gallery.model.feed
    );
    // The flag is consumed: a second SyncDone reloads nothing.
    assert!(
        !on_sync_done(&mut s),
        "the reload flag was consumed by the first SyncDone"
    );
}

/// Unarchiving is the other way back into All; archiving and failed replies
/// must not reload.
#[test]
fn only_a_successful_return_to_all_reloads() {
    // Unarchive (visibility Visible) success reloads, via the Archive ops.
    let mut s = State::default();
    s.archive.ops = pending(
        1,
        PendingOp::SetFileVisibility {
            files: vec![101],
            visibility: LibraryVisibility::Visible,
        },
    );
    s.trash_link.test_arm_in_flight(MutateTarget::ArchiveOps, 1);
    assert!(on_mutate(&mut s, MutateReply::FileVisibilitySet { attempt: 1 }));
    on_sync_done(&mut s);
    assert!(
        matches!(
            s.gallery.model.feed,
            FeedState::Failed {
                phase: FailedPhase::SyncedTimeline,
                ..
            }
        ),
        "unarchive success reloads: {:?}",
        s.gallery.model.feed
    );

    // Archive (visibility Archived) success leaves All; no reload.
    let mut s = State {
        gallery_ops: pending(
            1,
            PendingOp::SetFileVisibility {
                files: vec![101],
                visibility: LibraryVisibility::Archived,
            },
        ),
        ..State::default()
    };
    s.trash_link.test_arm_in_flight(MutateTarget::GalleryOps, 1);
    on_mutate(&mut s, MutateReply::FileVisibilitySet { attempt: 1 });
    on_sync_done(&mut s);
    assert_eq!(s.gallery.model.feed, FeedState::Live, "archiving must not reload All");

    // A failed restore does not reload either.
    let mut s = State::default();
    s.trash.ops = pending(
        1,
        PendingOp::Restore {
            files: vec![101],
            destination: 42,
        },
    );
    s.trash_link.test_arm_in_flight(MutateTarget::TrashOps, 1);
    on_mutate(
        &mut s,
        MutateReply::Failed {
            attempt: 1,
            reason: MutateFailure::Transient,
        },
    );
    on_sync_done(&mut s);
    assert_eq!(
        s.gallery.model.feed,
        FeedState::Live,
        "a failed restore must not reload All"
    );
}

/// Local CodeRabbit round on this fix: a reply that changes the UI must
/// still release the queued mutation. Routing the first reply returns
/// `true`; short-circuiting the send on it stranded the second request
/// `InFlight` forever (`pump` only runs from `Idle`). With no engine
/// linked, the released send is refused at once, so the second machine
/// settles `Failed` instead of staying `Pending`.
#[test]
fn reply_releases_queued_mutation_even_when_routing_changed_ui() {
    let mut s = State::default();
    s.trash.ops = pending(
        1,
        PendingOp::Restore {
            files: vec![101],
            destination: 42,
        },
    );
    s.archive.ops = pending(
        1,
        PendingOp::SetFileVisibility {
            files: vec![102],
            visibility: LibraryVisibility::Visible,
        },
    );
    s.trash_link.test_arm_in_flight(MutateTarget::TrashOps, 1);
    s.trash_link.test_queue(
        MutateTarget::ArchiveOps,
        MutateRequest::SetFileVisibility {
            attempt: 1,
            files: vec![102],
            visibility: LibraryVisibility::Visible,
        },
    );
    assert!(on_mutate(
        &mut s,
        MutateReply::Restored {
            attempt: 1,
            collection: 42
        }
    ));
    assert!(
        matches!(s.archive.ops, FileOpsState::Failed { .. }),
        "the queued mutation was sent (refused here: no engine) and answered: {:?}",
        s.archive.ops
    );
}

/// The flag must survive a busy feed: a `Syncing` gallery's own `SyncDone`
/// reload can read the replica before the restore's reconcile sync lands,
/// so consuming the flag there would lose the photo again. It fires on the
/// first poll that finds the feed `Live` (the no-engine endpoint turns the
/// issued load into the synced-timeline failure, as in the test above).
#[test]
fn reload_flag_survives_a_busy_feed_and_fires_when_live() {
    let mut s = State::default();
    s.trash.ops = pending(
        1,
        PendingOp::Restore {
            files: vec![101],
            destination: 42,
        },
    );
    s.trash_link.test_arm_in_flight(MutateTarget::TrashOps, 1);
    assert!(on_mutate(
        &mut s,
        MutateReply::Restored {
            attempt: 1,
            collection: 42
        }
    ));

    // No SyncDone since the reply: the tick-fired reload must not read the
    // replica before the reconcile sync commits the restore.
    assert!(
        !fire_gallery_reload_if_ready(&mut s),
        "no sync seen yet: the reload waits"
    );

    s.gallery.model.feed = FeedState::Syncing;
    on_sync_done(&mut s);
    assert!(
        !fire_gallery_reload_if_ready(&mut s),
        "a Syncing feed does not consume the flag"
    );
    assert_eq!(s.gallery.model.feed, FeedState::Syncing);

    s.gallery.model.feed = FeedState::Loading {
        purpose: ente_feature_gallery::machine::Purpose::Synced,
        offset: 0,
        pages: Vec::new(),
        prefix_end: None,
    };
    assert!(
        !fire_gallery_reload_if_ready(&mut s),
        "a loading feed does not consume the flag"
    );

    s.gallery.model.feed = FeedState::Live;
    assert!(
        fire_gallery_reload_if_ready(&mut s),
        "a settled Live feed fires the reload"
    );
    assert!(
        matches!(
            s.gallery.model.feed,
            FeedState::Failed {
                phase: FailedPhase::SyncedTimeline,
                ..
            }
        ),
        "the reload load was issued (refused only for lack of an engine): {:?}",
        s.gallery.model.feed
    );
    assert!(!fire_gallery_reload_if_ready(&mut s), "the flag is consumed by firing");
}

#[test]
fn registered_scenes_match_the_fixture_lists() {
    let names: Vec<&str> = scenes().iter().map(|(name, _)| *name).collect();
    let mut expected: Vec<&str> = fixture::SCENES_TRASH.to_vec();
    expected.extend(fixture::SCENES_ARCHIVE.iter().copied());
    assert_eq!(names, expected);
    assert_eq!(fixture::all_scenes().len(), names.len());
}
