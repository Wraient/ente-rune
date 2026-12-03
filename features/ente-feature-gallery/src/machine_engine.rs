//! Engine event and timeline transitions for [`super::Model`].

use std::collections::HashSet;

use ente_store::File;
use ente_sync::auth::AuthState;
use ente_sync::{Event as EngineEvent, Operation};

use super::{
    FailedPhase, FeedState, GalleryEffect, Model, PAGE, Purpose, TileEvent, reconcile_timeline_viewport, relayout,
    step_tiles,
};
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
                };
                fx.push(GalleryEffect::LoadTimeline { offset: 0 });
                fx.push(GalleryEffect::Rebuild);
            }
        }
        EngineEvent::AuthChanged(AuthState::SignOutFailed) => {
            step_tiles(m, TileEvent::Clear, fx);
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
                m.items.clear();
                m.feed = FeedState::SignedOut;
                relayout(m, fx);
            }
        }
        EngineEvent::Timeline(files) => timeline(m, files, fx),
        // Sync skips undecryptable items via `Error { operation: Operation::Sync }` before `SyncDone`;
        // still reload the timeline so every readable synced item becomes visible.
        EngineEvent::SyncDone(_)
            if matches!(
                m.feed,
                FeedState::Syncing
                    | FeedState::Failed {
                        phase: FailedPhase::Sync,
                        ..
                    }
            ) =>
        {
            let was_failed = matches!(m.feed, FeedState::Failed { .. });
            m.feed = FeedState::Loading {
                purpose: Purpose::Synced,
                offset: 0,
                pages: Vec::new(),
            };
            fx.push(GalleryEffect::LoadTimeline { offset: 0 });
            if was_failed {
                fx.push(GalleryEffect::Rebuild);
            }
        }
        EngineEvent::ThumbnailReady {
            id,
            generation,
            token,
            jpeg,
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
        EngineEvent::FullFileReady { .. }
        | EngineEvent::Viewer(_)
        | EngineEvent::ViewerProgress { .. }
        | EngineEvent::ViewerWake { .. } => {}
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
                        purpose: Purpose::Synced,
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

fn timeline(m: &mut Model, files: Vec<File>, fx: &mut Vec<GalleryEffect>) {
    let FeedState::Loading { purpose, offset, pages } = &mut m.feed else {
        return;
    };
    let full = files.len() == PAGE;
    *offset += files.len();
    pages.extend(files);
    if full {
        fx.push(GalleryEffect::LoadTimeline { offset: *offset });
        return;
    }
    let purpose = *purpose;
    let pages = std::mem::take(pages);
    m.items = pages
        .iter()
        .map(|f| Item {
            id: f.id,
            day: m.calendar.day(f.creation_time),
        })
        .collect();
    let present: HashSet<i64> = m.items.iter().map(|i| i.id).collect();
    m.feed = match purpose {
        Purpose::Cached => {
            fx.push(GalleryEffect::Sync);
            FeedState::Syncing
        }
        Purpose::Synced => FeedState::Live,
    };
    relayout(m, fx);
    // Live timeline reloads reconcile on measured layouts via `TimelineViewport` (keeping `Resting`
    // intact and clearing only visible `Failed` entries when synced) before admitting new requests;
    // `Retain` is only the unmeasured-layout (or pre-`VisibleRows`, no-entries) fallback.
    if !reconcile_timeline_viewport(m, purpose == Purpose::Synced, fx) {
        step_tiles(
            m,
            TileEvent::Retain {
                present,
                clear_failed: purpose == Purpose::Synced,
            },
            fx,
        );
    }
}
