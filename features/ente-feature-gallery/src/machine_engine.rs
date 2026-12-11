//! Engine event and timeline transitions for [`super::Model`].

use std::collections::HashSet;

use ente_store::File;
use ente_sync::auth::AuthState;
use ente_sync::{Event as EngineEvent, Operation};

use super::{
    FailedPhase, FeedState, GalleryEffect, Model, PAGE, Purpose, TileEvent, reconcile_timeline_viewport, relayout,
    step_tiles,
};
use crate::FileKind;
use crate::Item;

pub(super) fn handle_engine(m: &mut Model, event: EngineEvent, fx: &mut Vec<GalleryEffect>) {
    if matches!(m.feed, FeedState::DecoderUnavailable(_)) {
        return;
    }
    match event {
        EngineEvent::AuthChanged(AuthState::SignedIn { .. }) => {
            if matches!(
                m.feed,
                FeedState::Connecting | FeedState::SignedOut | FeedState::Failed { .. }
            ) {
                m.feed = FeedState::Loading {
                    purpose: Purpose::Cached,
                    offset: 0,
                    pages: Vec::new(),
                    prefix_end: None,
                };
                fx.push(GalleryEffect::LoadTimeline { offset: 0 });
                fx.push(GalleryEffect::Rebuild);
            }
        }
        EngineEvent::AuthChanged(AuthState::SignOutFailed) => {
            step_tiles(m, TileEvent::Clear, fx);
            m.tombstones.clear(m.tiles.generation());
            m.items.clear();
            m.feed = FeedState::Failed {
                phase: FailedPhase::Logout,
                message: "could not sign out cleanly; try signing out again".into(),
            };
            relayout(m, fx);
        }
        EngineEvent::AuthChanged(_) => {
            if m.feed != FeedState::SignedOut {
                step_tiles(m, TileEvent::Clear, fx);
                m.tombstones.clear(m.tiles.generation());
                m.items.clear();
                m.feed = FeedState::SignedOut;
                relayout(m, fx);
            }
        }
        // Official collection.ts:280-281 removes deleted ids during each diff page.
        // Source rev 82415edd33928745d9b0ac1b2eccbe6755d7ee7d; overflow fails closed.
        EngineEvent::FilesRemoved { generation, files } => {
            if generation != m.tiles.generation() {
                return;
            }
            match &m.feed {
                FeedState::Connecting | FeedState::SignedOut | FeedState::DecoderUnavailable(_) => return,
                FeedState::Loading { .. } | FeedState::Syncing | FeedState::Live | FeedState::Failed { .. } => {}
            }
            let old_len = m.items.len();
            match files {
                ente_sync::RemovedFiles::Ids(ids) => {
                    let removed: HashSet<_> = ids.into_iter().collect();
                    // Keep the dropped entries so a later stage that makes them visible again
                    // can put them back without waiting for the reload (bounded metadata only).
                    // Entries pruned from a buffered load are kept too: a retry may be loading
                    // a fresh timeline while the restore arrives.
                    let mut gone = Vec::new();
                    m.items.retain(|item| {
                        let keep = !removed.contains(&item.id);
                        if !keep {
                            gone.push(*item);
                        }
                        keep
                    });
                    if let FeedState::Loading { pages, .. } = &mut m.feed {
                        pages.retain(|item| {
                            let keep = !removed.contains(&item.id);
                            if !keep {
                                gone.push(*item);
                            }
                            keep
                        });
                    }
                    m.tombstones.remember(generation, gone);
                }
                ente_sync::RemovedFiles::Overflowed => return,
            }
            if m.items.len() != old_len {
                after_timeline_items_changed(m, fx);
            }
        }
        // A stage that made a previously reported removal visible again (restore, or a move
        // whose destination album sorts later) re-inserts its tombstoned entry immediately;
        // the next reload is not required to succeed for the tile to return.
        EngineEvent::FilesRestored { generation, ids } => {
            if generation != m.tiles.generation() {
                return;
            }
            match &m.feed {
                FeedState::Connecting | FeedState::SignedOut | FeedState::DecoderUnavailable(_) => return,
                FeedState::Loading { .. } | FeedState::Syncing | FeedState::Live | FeedState::Failed { .. } => {}
            }
            let restored = m.tombstones.take(generation, &ids);
            if restored.is_empty() {
                return;
            }
            let items = std::mem::take(&mut m.items);
            m.items = merge_timeline(items, restored.iter().copied());
            if let FeedState::Loading { pages, prefix_end, .. } = &mut m.feed {
                // Only items inside the already-read prefix belong in the buffer; an older
                // restored item is left to the outstanding pagination, so the buffer stays
                // sorted and a later page cannot append it twice. The boundary is remembered
                // separately: pruning may empty `pages` without un-reading the prefix.
                let boundary = *prefix_end;
                let in_prefix = restored
                    .iter()
                    .copied()
                    .filter(|item| boundary.is_some_and(|end| (item.creation_time, item.id) >= end));
                let buffered = std::mem::take(pages);
                *pages = merge_timeline(buffered, in_prefix);
            }
            after_timeline_items_changed(m, fx);
        }
        EngineEvent::Timeline(files) => timeline(m, files, fx),
        // Sync skips undecryptable items via `Error { operation: Operation::Sync }` before `SyncDone`;
        // still reload the timeline so every readable synced item becomes visible. Tombstones stay
        // for cross-sync restores; they retire on reload completion, `take`, or generation change.
        //
        // A sync that committed while the feed sits `Live` (an upload's reconcile sync, a
        // mutation's, or any later sync bringing remote changes) refreshes the shown timeline
        // the same way: the reload keeps the current items until it completes, so the scroll
        // anchor does not move. This matches the official app, whose gallery re-pulls after
        // every upload (`postUploadAction`, web/apps/photos/src/components/Upload.tsx:1014-1017
        // at rev 82415edd) and dispatches the pulled files unconditionally
        // (`use-gallery-library.ts:71-89`). A `SyncDone` landing mid-reload marks the
        // load `SyncedAgain` instead of restarting it: timeline answers carry no
        // attempt tag, and the in-flight load owns the single outstanding page
        // request, so discarding its buffered pages could accept a stale page into
        // the replacement load and finish with only that page. Finishing the current
        // load first keeps request/answer pairing intact; the follow-up load then
        // reads the post-commit replica. `Loading { Cached }` is left alone — its
        // completion starts a sync whose `SyncDone` reloads. A fixture library is not
        // the replica, so its `Live` never reloads on engine syncs.
        EngineEvent::SyncDone(_) => match &m.feed {
            FeedState::Syncing
            | FeedState::Failed {
                phase: FailedPhase::Sync,
                ..
            } => begin_synced_load_after_sync(m, fx),
            FeedState::Live => {
                if m.source() == crate::machine::Source::Engine {
                    super::begin_synced_timeline_load(m, fx);
                }
            }
            FeedState::Failed {
                phase: FailedPhase::SyncedTimeline,
                ..
            } => super::begin_synced_timeline_load(m, fx),
            FeedState::Loading {
                purpose: Purpose::Synced,
                ..
            } => {
                if let FeedState::Loading { purpose, .. } = &mut m.feed {
                    *purpose = Purpose::SyncedAgain;
                }
            }
            FeedState::Connecting
            | FeedState::SignedOut
            | FeedState::Loading {
                purpose: Purpose::Cached | Purpose::SyncedAgain,
                ..
            }
            | FeedState::Failed {
                phase: FailedPhase::Connect | FailedPhase::CachedTimeline | FailedPhase::Logout,
                ..
            }
            | FeedState::DecoderUnavailable(_) => {}
        },
        // An unchanged sync committed nothing (every diff page empty): it
        // still settles the initial `Syncing` feed and retries a failed synced
        // load, but a `Live` feed must not reload — the periodic and focus
        // syncs (issue #189) would otherwise re-read the whole timeline every
        // 5 minutes and on every window focus. A load already in flight reads
        // the same replica, so it is not marked `SyncedAgain` either.
        EngineEvent::SyncUnchanged(_) => match &m.feed {
            FeedState::Syncing
            | FeedState::Failed {
                phase: FailedPhase::Sync,
                ..
            } => begin_synced_load_after_sync(m, fx),
            FeedState::Failed {
                phase: FailedPhase::SyncedTimeline,
                ..
            } => super::begin_synced_timeline_load(m, fx),
            FeedState::Live
            | FeedState::Loading { .. }
            | FeedState::Connecting
            | FeedState::SignedOut
            | FeedState::Failed {
                phase: FailedPhase::Connect | FailedPhase::CachedTimeline | FailedPhase::Logout,
                ..
            }
            | FeedState::DecoderUnavailable(_) => {}
        },
        EngineEvent::ThumbnailReady {
            id,
            generation,
            token,
            jpeg,
            ..
        } => {
            step_tiles(
                m,
                TileEvent::ThumbReady {
                    id,
                    generation,
                    token,
                    jpeg,
                },
                fx,
            );
        }
        EngineEvent::ThumbnailFailed {
            id, generation, token, ..
        } => {
            step_tiles(m, TileEvent::ThumbFailed { id, generation, token }, fx);
        }
        EngineEvent::ThumbnailsOverloaded {
            generation,
            requests,
            overflowed,
            watermark,
            ..
        } => {
            step_tiles(
                m,
                TileEvent::Overloaded {
                    generation,
                    requests,
                    overflowed,
                    watermark,
                },
                fx,
            );
        }
        EngineEvent::Viewer(_) | EngineEvent::ViewerProgress { .. } | EngineEvent::ViewerWake { .. } => {}
        EngineEvent::Error { operation, message } => {
            let phase = match (&m.feed, operation) {
                (
                    FeedState::Loading {
                        purpose: Purpose::Cached,
                        ..
                    },
                    Operation::Timeline,
                ) => Some(FailedPhase::CachedTimeline),
                (
                    FeedState::Loading {
                        purpose: Purpose::Synced | Purpose::SyncedAgain,
                        ..
                    },
                    Operation::Timeline,
                ) => Some(FailedPhase::SyncedTimeline),
                (FeedState::Syncing, Operation::Sync | Operation::SyncWorker) => Some(FailedPhase::Sync),
                (FeedState::Connecting, Operation::Engine | Operation::Resume | Operation::ResumeReplica) => {
                    Some(FailedPhase::Connect)
                }
                _ => None,
            };
            if let Some(phase) = phase {
                m.feed = FeedState::Failed { phase, message };
                fx.push(GalleryEffect::Rebuild);
            }
        }
        // Progress, storage notes and passkey prompts are not the gallery's.
        _ => {}
    }
}

/// A finished sync (changed or not) settles a `Syncing` feed into its synced
/// timeline load; a failed sync load also rebuilds so the error screen clears.
fn begin_synced_load_after_sync(m: &mut Model, fx: &mut Vec<GalleryEffect>) {
    let was_failed = matches!(m.feed, FeedState::Failed { .. });
    m.feed = FeedState::Loading {
        purpose: Purpose::Synced,
        offset: 0,
        pages: Vec::new(),
        prefix_end: None,
    };
    fx.push(GalleryEffect::LoadTimeline { offset: 0 });
    if was_failed {
        fx.push(GalleryEffect::Rebuild);
    }
}

fn after_timeline_items_changed(m: &mut Model, fx: &mut Vec<GalleryEffect>) {
    let present = m.items.iter().map(|item| item.id).collect();
    step_tiles(
        m,
        TileEvent::Retain {
            present,
            clear_failed: false,
        },
        fx,
    );
    relayout(m, fx);
    reconcile_timeline_viewport(m, false, fx);
}

/// Merge restored entries into an already sorted (newest first, then id descending) list.
/// One pass; an id already present wins, and restored ids keep their timeline position.
fn merge_timeline(existing: Vec<Item>, incoming: impl IntoIterator<Item = Item>) -> Vec<Item> {
    let mut incoming = incoming.into_iter().peekable();
    let mut merged = Vec::with_capacity(existing.len());
    for item in existing {
        while let Some(next) = incoming.peek()
            && (next.creation_time, next.id) > (item.creation_time, item.id)
        {
            merged.push(*next);
            incoming.next();
        }
        if incoming.peek().is_some_and(|next| next.id == item.id) {
            incoming.next();
        }
        merged.push(item);
    }
    merged.extend(incoming);
    merged
}

fn timeline(m: &mut Model, files: Vec<File>, fx: &mut Vec<GalleryEffect>) {
    let calendar = &m.calendar;
    let FeedState::Loading {
        purpose,
        offset,
        pages,
        prefix_end,
    } = &mut m.feed
    else {
        return;
    };
    let full = files.len() == PAGE;
    *offset += files.len();
    pages.extend(files.into_iter().map(|file| Item {
        id: file.id,
        owner_id: file.owner_id,
        creation_time: file.creation_time,
        day: calendar.day(file.creation_time),
        kind: FileKind::from_store(&file.kind),
    }));
    if let Some(last) = pages.last() {
        *prefix_end = Some((last.creation_time, last.id));
    }
    if full {
        fx.push(GalleryEffect::LoadTimeline { offset: *offset });
        return;
    }
    let purpose = *purpose;
    m.items = std::mem::take(pages);
    // A completed reload replaces the list: tombstones from the interrupted sync are stale.
    m.tombstones.clear(m.tiles.generation());
    let present: HashSet<i64> = m.items.iter().map(|i| i.id).collect();
    // A load marked `SyncedAgain` (a sync committed during it) immediately loads
    // again instead of settling `Live` on the pre-commit list; its items stay
    // shown until that follow-up load completes.
    let synced = matches!(purpose, Purpose::Synced | Purpose::SyncedAgain);
    match purpose {
        Purpose::Cached => {
            fx.push(GalleryEffect::Sync {
                generation: m.tiles.generation(),
            });
            m.feed = FeedState::Syncing;
        }
        Purpose::Synced => m.feed = FeedState::Live,
        Purpose::SyncedAgain => super::begin_synced_timeline_load(m, fx),
    }
    relayout(m, fx);
    // Live timeline reloads reconcile on measured layouts via `TimelineViewport` (keeping `Resting`
    // intact and clearing only visible `Failed` entries when synced) before admitting new requests;
    // `Retain` is only the unmeasured-layout (or pre-`VisibleRows`, no-entries) fallback.
    if !reconcile_timeline_viewport(m, synced, fx) {
        step_tiles(
            m,
            TileEvent::Retain {
                present,
                clear_failed: synced,
            },
            fx,
        );
    }
}
