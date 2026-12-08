//! Viewer host (slice 3c-1): opens the viewer from a gallery tile, runs its close and timer
//! effects, and feeds the Fit host the current photo through the feature's source machine.
//!
//! The viewer covers the still-mounted gallery, as Electron's `FileListWithViewer.tsx:142-174`
//! (ente 82415edd) keeps the list under the file viewer, so the grid's scroll position survives.
//! Closing returns focus to the opened tile, as photoswipe's default `returnFocus` does.

use std::time::Duration;

use ente_feature_viewer::source::{self, SourceEffect, SourceEvent};
use ente_feature_viewer::{FileKind, Source, ViewerEffect, ViewerEvent, ViewerItem, ViewerState, Viewport};
use rune::Tx;

use crate::{State, ViewerMount};

/// The viewer's single pending wake (`ViewerEffect::WakeAt`): fullscreen control auto-hide and
/// retry backoff. A newer `WakeAt` replaces it; `CancelWake` drops only its own timer.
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
    let fx = s.viewer.take_host_effects();
    changed |= run(s, fx, now, tx);
    if let ViewerTimer::Armed { timer, deadline } = s.viewer_timer
        && now >= deadline
    {
        s.viewer_timer = ViewerTimer::Idle;
        let fx = s.viewer.dispatch(now, ViewerEvent::Wake { timer });
        changed |= run(s, fx, now, tx);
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
    changed |= feed(s, SourceEvent::Current(current));
    changed
}

/// A fetched file's plaintext arrived (`ente_sync::Event::FullFileReady`).
pub(crate) fn ready(s: &mut State, file: i64, path: std::path::PathBuf) -> bool {
    feed(s, SourceEvent::Ready { file, path })
}

/// Opens the viewer on `id` over the gallery's current list (`handleThumbnailClick`).
fn open(s: &mut State, id: i64, now: f64, tx: &mut Tx) -> bool {
    let Some(index) = s.gallery.model.items.iter().position(|item| item.id == id) else {
        return false;
    };
    let tiles = &s.gallery.model.tiles;
    let items = s
        .gallery
        .model
        .items
        .iter()
        .map(|item| ViewerItem {
            id: item.id,
            title: String::new(),
            creation_time: item.creation_time,
            kind: match item.kind {
                ente_feature_gallery::FileKind::Image => FileKind::Image,
                ente_feature_gallery::FileKind::Video => FileKind::Video,
                ente_feature_gallery::FileKind::LivePhoto => FileKind::LivePhoto,
                ente_feature_gallery::FileKind::Unknown => FileKind::Unknown,
            },
            width: None,
            height: None,
            size_bytes: None,
            // Only thumbnails the gallery already holds within its budget; the viewer shares them.
            thumb: tiles
                .get(&item.id)
                .filter(|tile| matches!(tile.state, ente_feature_gallery::tiles::TileState::Ready { .. }))
                .map(|tile| tile.pixels.clone()),
        })
        .collect();
    let source = match s.gallery.model.source() {
        ente_feature_gallery::machine::Source::Fixture => Source::Fixture,
        ente_feature_gallery::machine::Source::Engine => Source::Engine,
    };
    // The viewer's first layout reports the real size (`Resized`); the window sync machine
    // converges fullscreen the same way.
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

/// Runs the effects this slice owns. Fetch/decode effects stay with the source machine and the
/// Fit host until slice 3c-2 routes the leased engine fetch; scenes never run them either.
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
            ViewerEffect::FetchFullFile { .. }
            | ViewerEffect::CancelFullFile { .. }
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

fn feed(s: &mut State, event: SourceEvent) -> bool {
    let mut queue = std::collections::VecDeque::from([event]);
    let mut changed = false;
    while let Some(event) = queue.pop_front() {
        for effect in source::step(&mut s.viewer_source, event) {
            changed = true;
            match effect {
                SourceEffect::Fetch { file } => match (s.gallery.model.source(), s.engine()) {
                    // Fixture libraries have no files: every still image shows the Fit fixture.
                    (ente_feature_gallery::machine::Source::Fixture, _) => queue.push_back(SourceEvent::Ready {
                        file,
                        path: ente_feature_viewer::fixture::FIT_FIXTURE.into(),
                    }),
                    (ente_feature_gallery::machine::Source::Engine, Some(engine)) => {
                        if let Err(refused) = engine.send(ente_sync::Command::RequestFullFile { id: file }) {
                            log::warn!("viewer: engine refused a full-file request ({:?})", refused.reason);
                        }
                    }
                    (ente_feature_gallery::machine::Source::Engine, None) => {
                        log::warn!("viewer: no engine for a full-file request");
                    }
                },
                SourceEffect::Show(path) => s.fit.borrow_mut().show(path),
                SourceEffect::Close => s.fit.borrow_mut().close(),
            }
        }
    }
    changed
}
