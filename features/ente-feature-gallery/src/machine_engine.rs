//! Engine event and timeline transitions for [`super::Model`].

use std::collections::HashSet;

use ente_store::File;
use ente_sync::Event as EngineEvent;
use ente_sync::auth::AuthState;

use super::{
    FailedPhase, FeedState, GalleryEffect, Model, PAGE, Purpose, TileEvent, TileState, refresh_viewport, relayout,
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
                operation: "logout",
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
        // Sync skips undecryptable items via `Error { operation: "sync" }` before `SyncDone`;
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
        EngineEvent::ThumbnailReady { id, generation, jpeg } => {
            step_tiles(m, TileEvent::ThumbReady { id, generation, jpeg }, fx);
        }
        EngineEvent::ThumbnailFailed { id, generation, .. } => {
            step_tiles(m, TileEvent::ThumbFailed { id, generation }, fx);
        }
        EngineEvent::ThumbnailsOverloaded {
            generation,
            ids,
            overflowed,
        } => {
            step_tiles(
                m,
                TileEvent::Overloaded {
                    generation,
                    ids,
                    overflowed,
                },
                fx,
            );
        }
        EngineEvent::FullFileReady { .. } => {}
        EngineEvent::Error { operation, message } => {
            let phase = match (&m.feed, operation) {
                (
                    FeedState::Loading {
                        purpose: Purpose::Cached,
                        ..
                    },
                    "timeline",
                ) => Some(FailedPhase::CachedTimeline),
                (
                    FeedState::Loading {
                        purpose: Purpose::Synced,
                        ..
                    },
                    "timeline",
                ) => Some(FailedPhase::SyncedTimeline),
                (FeedState::Syncing, "sync" | "sync worker") => Some(FailedPhase::Sync),
                (FeedState::Connecting, "engine" | "resume" | "resume replica") => Some(FailedPhase::Connect),
                _ => None,
            };
            if let Some(phase) = phase {
                m.feed = FeedState::Failed {
                    operation,
                    phase,
                    message,
                };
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
    let mut cleared_failed = false;
    m.tiles.entries.retain(|id, tile| {
        let keep = present.contains(id) && !(purpose == Purpose::Synced && tile.state == TileState::Failed);
        if !keep {
            m.tiles.reserved -= tile.state.reserved_bytes();
            if purpose == Purpose::Synced && tile.state == TileState::Failed {
                cleared_failed = true;
            }
        }
        keep
    });
    m.feed = match purpose {
        Purpose::Cached => {
            fx.push(GalleryEffect::Sync);
            FeedState::Syncing
        }
        Purpose::Synced => FeedState::Live,
    };
    if cleared_failed {
        // Bumping generation avoids stale answers from cleared items interfering after resync.
        fx.push(GalleryEffect::Rebuild);
    }
    relayout(m, fx);
    refresh_viewport(m, fx);
}
