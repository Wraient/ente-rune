//! Viewer host (slice 3c-1): opens the viewer from a gallery tile, runs its close and timer
//! effects, and feeds the Fit host the current photo through the feature's source machine.
//! The viewer covers the still-mounted gallery, as `FileListWithViewer.tsx:169-174,218-262`
//! (ente 82415edd) mounts the list under it, so the grid's scroll position survives; closing
//! returns focus to the opened tile (`photoswipe-core.ts:196,261-265`). Gallery timeline changes
//! forward as `TimelineUpdated` (`photoswipe-core.ts:365-386`, `FileViewer.tsx:1426-1430`), and a
//! refused or failed full-file request backs off and ends in the viewer's retryable "Couldn't
//! download" state (corrupt bytes end it terminally instead).

use std::collections::VecDeque;
use std::time::Duration;

use ente_feature_viewer::source::{self, SourceEffect, SourceEvent, SourcePhase};
use ente_feature_viewer::{FileKind, Source, ViewerEffect, ViewerEvent, ViewerItem, ViewerState, Viewport};
use rune::Tx;

use crate::{State, ViewerMount};

/// One armed timer. The viewer uses it for fullscreen auto-hide and retry backoff; the source
/// machine arms the same type for its refusal backoff. `CancelWake` drops only its own token.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum ViewerTimer {
    #[default]
    Idle,
    Armed {
        timer: u64,
        deadline: f64,
    },
}

/// One poll's viewer work. Returns whether visible state changed.
pub(crate) fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    let mut changed = false;
    if let Some(id) = s.gallery.take_opened() {
        changed |= open(s, id, now, tx);
    }
    changed |= forward_timeline(s, now, tx);
    let fx = s.viewer.take_host_effects();
    changed |= run(s, fx, now, tx);
    if let ViewerTimer::Armed { timer, deadline } = s.viewer_timer
        && now >= deadline
    {
        s.viewer_timer = ViewerTimer::Idle;
        let fx = s.viewer.dispatch(now, ViewerEvent::Wake { timer });
        changed |= run(s, fx, now, tx);
    }
    if let ViewerTimer::Armed { timer, deadline } = s.source_timer
        && now >= deadline
    {
        s.source_timer = ViewerTimer::Idle;
        changed |= feed(s, now, SourceEvent::Wake { attempt: timer }, tx);
    }
    // Logout or a lost session closes the viewer; its runner settles like any other close.
    if matches!(s.viewer_mount, ViewerMount::Shown { .. })
        && !matches!(s.auth.auth(), ente_feature_auth::AuthState::SignedIn(_))
    {
        let fx = s.viewer.dispatch(now, ViewerEvent::SignedOut);
        changed |= run(s, fx, now, tx);
    }
    // Scenes mount fixture viewers without a tile and draw their own Fit state.
    let current = match s.viewer_mount {
        ViewerMount::Shown { opener: Some(_) } => current_still(s.viewer.state()),
        ViewerMount::Shown { opener: None } | ViewerMount::Hidden => None,
    };
    changed |= feed(s, now, SourceEvent::Current(current), tx);
    changed
}

/// A fetched file's plaintext arrived (`ente_sync::Event::FullFileReady`) for `token`. Only
/// the attempt the source is fetching now is answered: an older request's plaintext is stale
/// (a newer request owns the cache path), and the source has moved on.
pub(crate) fn ready(s: &mut State, now: f64, file: i64, token: u64, path: std::path::PathBuf, tx: &mut Tx) -> bool {
    if s.viewer_source.fetch_attempt(file) != Some(token) {
        return false;
    }
    feed(
        s,
        now,
        SourceEvent::Ready {
            file,
            attempt: token,
            path,
        },
        tx,
    )
}

/// An admitted full-file download failed (`ente_sync::Event::FullFileFailed`) for `token`.
/// An answer for any other file or attempt changes nothing: a superseded request's failure
/// must not fail the live one.
pub(crate) fn failed(s: &mut State, now: f64, file: i64, token: u64, retryable: bool, tx: &mut Tx) -> bool {
    if s.viewer_source.fetch_attempt(file) != Some(token) {
        return false;
    }
    feed(
        s,
        now,
        SourceEvent::Failed {
            file,
            attempt: token,
            retryable,
        },
        tx,
    )
}

/// Opens the viewer on `id` over the gallery's current list (`handleThumbnailClick`).
fn open(s: &mut State, id: i64, now: f64, tx: &mut Tx) -> bool {
    let Some(index) = s.gallery.model.items.iter().position(|item| item.id == id) else {
        return false;
    };
    let items = viewer_items(&s.gallery);
    let source = match s.gallery.model.source() {
        ente_feature_gallery::machine::Source::Fixture => Source::Fixture,
        ente_feature_gallery::machine::Source::Engine => Source::Engine,
    };
    // The first layout reports the real size (`Resized`); the window sync machine converges.
    let (width, height) = ente_ui::tokens::space::WINDOW;
    let fx = s.viewer.dispatch(
        now,
        ViewerEvent::Open {
            source,
            items,
            index,
            viewport: Viewport::new(width, height),
            fullscreen: false,
        },
    );
    if !s.viewer.state().is_open() {
        return false;
    }
    s.viewer_mount = ViewerMount::Shown { opener: Some(id) };
    s.viewer.set_return_focus(ente_feature_gallery::view::tile_key(id));
    run(s, fx, now, tx);
    tx.focus("viewer", false);
    true
}

/// Forwards a changed gallery list to the open viewer: `photoswipe-core.ts:365-386` remaps by
/// id and clamps when the current file is gone, while `FileViewer.tsx:1426-1430` closes the
/// viewer on an empty list.
fn forward_timeline(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    if !matches!(s.viewer_mount, ViewerMount::Shown { opener: Some(_) }) {
        return false;
    }
    let shown = s.viewer.state().items();
    let unchanged = s.gallery.model.items.len() == shown.len()
        && s.gallery
            .model
            .items
            .iter()
            .zip(shown)
            .all(|(item, viewer)| item.id == viewer.id && viewer_kind(item.kind) == viewer.kind);
    if unchanged {
        return false;
    }
    let items = viewer_items(&s.gallery);
    let fx = s.viewer.dispatch(
        now,
        ViewerEvent::TimelineUpdated {
            items,
            clear_failed: false,
        },
    );
    run(s, fx, now, tx)
}

fn viewer_items(gallery: &ente_feature_gallery::Gallery) -> Vec<ViewerItem> {
    let tiles = &gallery.model.tiles;
    gallery
        .model
        .items
        .iter()
        .map(|item| ViewerItem {
            id: item.id,
            title: String::new(),
            creation_time: item.creation_time,
            kind: viewer_kind(item.kind),
            width: None,
            height: None,
            size_bytes: None,
            // Only thumbnails the gallery already holds within its budget; the viewer shares them.
            thumb: tiles
                .get(&item.id)
                .filter(|tile| matches!(tile.state, ente_feature_gallery::tiles::TileState::Ready { .. }))
                .map(|tile| tile.pixels.clone()),
        })
        .collect()
}

const fn viewer_kind(kind: ente_feature_gallery::FileKind) -> FileKind {
    match kind {
        ente_feature_gallery::FileKind::Image => FileKind::Image,
        ente_feature_gallery::FileKind::Video => FileKind::Video,
        ente_feature_gallery::FileKind::LivePhoto => FileKind::LivePhoto,
        ente_feature_gallery::FileKind::Unknown => FileKind::Unknown,
    }
}

/// Runs the effects this slice owns; decode effects stay with the source machine and the Fit
/// host until 3c-2 routes the leased engine fetch.
fn run(s: &mut State, fx: Vec<ViewerEffect>, now: f64, tx: &mut Tx) -> bool {
    let mut changed = false;
    for effect in fx {
        match effect {
            // The view returns focus to the opener; a scene's viewer has no tile to return to
            // and keeps its closed placeholder.
            ViewerEffect::Closed { .. } => {
                if let ViewerMount::Shown { opener: Some(_) } = s.viewer_mount {
                    s.viewer_mount = ViewerMount::Hidden;
                    changed = true;
                }
                // A host-driven close (logout, emptied timeline) must not leave a stale opener.
                s.viewer.clear_return_focus();
            }
            ViewerEffect::WakeAt { deadline, timer } => {
                s.viewer_timer = ViewerTimer::Armed { timer, deadline };
                tx.wake_after(Duration::from_secs_f64((deadline - now).max(0.0)));
            }
            ViewerEffect::CancelWake { timer } => {
                if matches!(s.viewer_timer, ViewerTimer::Armed { timer: armed, .. } if armed == timer) {
                    s.viewer_timer = ViewerTimer::Idle;
                }
            }
            ViewerEffect::SetFullscreen(fullscreen) => tx.set_full_screen(fullscreen),
            ViewerEffect::Rebuild => changed = true,
            // Retry resets the failed slot and re-admits; the source machine owns the refusal.
            ViewerEffect::FetchFullFile { file_id, .. } => {
                if matches!(s.viewer_source.phase(), SourcePhase::Failed { file, .. } if file == file_id) {
                    changed |= feed(s, now, SourceEvent::Retry { file: file_id }, tx);
                }
            }
            ViewerEffect::CancelFullFile { .. }
            | ViewerEffect::DecodeFull { .. }
            | ViewerEffect::DecodeGeneration(_)
            | ViewerEffect::PaintFull { .. }
            | ViewerEffect::Resample { .. } => {}
        }
    }
    changed
}

/// The open viewer's current file when the Fit path draws it (still images, PLAN D8).
fn current_still(state: &ViewerState) -> Option<i64> {
    match state {
        ViewerState::Open(open) if open.current_item().kind == FileKind::Image => Some(open.current_item().id),
        ViewerState::Open(_) | ViewerState::Closed { .. } => None,
    }
}

fn feed(s: &mut State, now: f64, event: SourceEvent, tx: &mut Tx) -> bool {
    let mut queue = VecDeque::from([event]);
    let mut changed = false;
    while let Some(event) = queue.pop_front() {
        for effect in source::step(&mut s.viewer_source, now, event) {
            match effect {
                SourceEffect::Fetch { file, attempt } => match (s.gallery.model.source(), s.engine()) {
                    // Fixture libraries have no files: every still image shows the Fit fixture.
                    (ente_feature_gallery::machine::Source::Fixture, _) => queue.push_back(SourceEvent::Ready {
                        file,
                        attempt,
                        path: ente_feature_viewer::fixture::FIT_FIXTURE.into(),
                    }),
                    (ente_feature_gallery::machine::Source::Engine, Some(engine)) => {
                        if let Err(refused) = engine.send(ente_sync::Command::RequestFullFile {
                            id: file,
                            token: attempt,
                        }) {
                            log::warn!("viewer: engine refused a full-file request ({:?})", refused.reason);
                            queue.push_back(SourceEvent::Refused { file, attempt });
                        }
                    }
                    (ente_feature_gallery::machine::Source::Engine, None) => {
                        #[cfg(test)]
                        if s.test_fetch_admitted {
                            // The journey staged an admitted fetch; its engine answer arrives
                            // through `State::test_event`.
                            continue;
                        }
                        log::warn!("viewer: no engine for a full-file request");
                        queue.push_back(SourceEvent::Refused { file, attempt });
                    }
                },
                SourceEffect::Show(path) => {
                    s.fit.borrow_mut().show(path);
                    changed = true;
                }
                SourceEffect::Close => {
                    s.fit.borrow_mut().close();
                    changed = true;
                }
                SourceEffect::WakeAt { deadline, attempt } => {
                    s.source_timer = ViewerTimer::Armed {
                        timer: attempt,
                        deadline,
                    };
                    tx.wake_after(Duration::from_secs_f64((deadline - now).max(0.0)));
                }
                SourceEffect::CancelWake { attempt } => {
                    if matches!(s.source_timer, ViewerTimer::Armed { timer: armed, .. } if armed == attempt) {
                        s.source_timer = ViewerTimer::Idle;
                    }
                }
                SourceEffect::Failed { file, retryable } => {
                    let fx = s.viewer.dispatch(
                        now,
                        ViewerEvent::SourceFailed {
                            file_id: file,
                            retryable,
                        },
                    );
                    changed |= run(s, fx, now, tx);
                }
            }
        }
    }
    changed
}
