//! Engine event and timeline transitions for [`super::Model`].

use std::collections::HashSet;

use ente_media::{Budget, Job, JobSource};
use ente_store::File;
use ente_sync::Event as EngineEvent;
use ente_sync::auth::AuthState;

use super::{
    FeedState, GalleryEffect, LayoutState, Model, PAGE, Purpose, RetryEvent, TileState, refresh_wanted, relayout,
    request_visible, retry_idle, step_retry,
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
            step_retry(m, RetryEvent::Cancel, fx);
            m.items.clear();
            m.on_screen.clear();
            m.wanted.clear();
            m.wanted_order.clear();
            m.tiles.clear();
            m.cache.clear();
            m.feed = FeedState::Failed {
                operation: "logout",
                message: "could not sign out cleanly; try signing out again".into(),
            };
            relayout(m, fx);
        }
        EngineEvent::AuthChanged(_) => {
            if m.feed != FeedState::SignedOut {
                step_retry(m, RetryEvent::Cancel, fx);
                m.feed = FeedState::SignedOut;
                m.items.clear();
                m.on_screen.clear();
                m.wanted.clear();
                m.wanted_order.clear();
                m.tiles.clear();
                m.cache.clear();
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
                        operation: "sync" | "sync worker",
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
            let decoding = m.tiles.get_mut(&id).is_some_and(|tile| {
                let matches = tile.state == (TileState::Fetching { generation });
                if matches {
                    tile.state = TileState::Decoding { generation };
                }
                matches
            });
            if decoding {
                step_retry(m, RetryEvent::Progress, fx);
                let target_px = match &m.layout {
                    LayoutState::Measured(l) => l.target_px,
                    LayoutState::Unmeasured => 256,
                };
                fx.push(GalleryEffect::Decode(Job {
                    id,
                    generation,
                    target_px,
                    source: JobSource::Encoded(jpeg),
                }));
            }
            retry_idle(m, fx);
        }
        EngineEvent::ThumbnailFailed { id, generation, .. } => {
            if let Some(tile) = m.tiles.get_mut(&id)
                && tile.state == (TileState::Fetching { generation })
            {
                tile.state = TileState::Failed;
            }
            retry_idle(m, fx);
        }
        EngineEvent::ThumbnailsOverloaded {
            generation,
            ids,
            overflowed,
        } => {
            let mut removed_wanted = false;
            if overflowed {
                m.tiles.retain(|id, t| {
                    let drop = t.state == (TileState::Fetching { generation });
                    if drop {
                        removed_wanted |= m.wanted.contains(id);
                    }
                    !drop
                });
            } else {
                for id in ids {
                    if m.tiles
                        .get(&id)
                        .is_some_and(|t| t.state == (TileState::Fetching { generation }))
                    {
                        m.tiles.remove(&id);
                        removed_wanted |= m.wanted.contains(&id);
                    }
                }
            }
            if removed_wanted && m.cache.budget() != Budget::IDLE {
                step_retry(m, RetryEvent::NeedRetry, fx);
            }
        }
        EngineEvent::FullFileReady { .. } => retry_idle(m, fx),
        EngineEvent::Error { operation, message } => {
            let fails = matches!(
                (&m.feed, operation),
                (FeedState::Loading { .. }, "timeline")
                    | (FeedState::Syncing, "sync" | "sync worker")
                    | (FeedState::Connecting, "engine" | "resume" | "resume replica")
            );
            if fails {
                m.feed = FeedState::Failed { operation, message };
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
    // Retry failed tiles once a synced timeline lands (e.g. a previously unreadable or transient
    // thumbnail whose sync completed).
    m.tiles.retain(|id, tile| {
        let keep = present.contains(id) && !(purpose == Purpose::Synced && tile.state == TileState::Failed);
        if !keep {
            m.cache.remove(id);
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
    step_retry(m, RetryEvent::Progress, fx);
    relayout(m, fx);
    refresh_wanted(m);
    request_visible(m, fx);
}
