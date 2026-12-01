//! The Photos "All" timeline: a date-grouped, virtualized thumbnail grid over the real library
//! (through `ente_sync::Engine`) or a synthetic `--fixture` library.
//!
//! Shape: [`machine`] holds the explicit state machines and the pure `step`; [`services`] runs
//! their effects; [`view`] draws the model; [`Gallery`] ties them together for the app.

#![forbid(unsafe_code)]

pub mod dates;
pub mod fixture;
pub mod layout;
pub mod machine;
pub mod services;
pub mod tiles;
pub mod view;

use jiff::civil::Date;
use rune::{Tx, Waker};

use dates::Calendar;
#[cfg(test)]
use machine::TileState;
use machine::{FailedPhase, FeedState, GalleryEvent, JumpState, Model, Source, step};
use services::Services;

/// One timeline entry: a file id and the local day it was taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Item {
    pub id: i64,
    pub day: Date,
}

/// What the app shell shows in the content area.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Screen {
    /// The timeline grid (possibly still empty while the first page loads).
    Grid,
    /// Sync failed while cached items remain available; show an unobtrusive warning over the grid.
    Degraded(String),
    /// No session; sign-in arrives in S3.
    SignedOut,
    /// Waiting for the engine before anything can be shown.
    Starting,
    Failed(String),
}

/// Numbers for benches and real-data checks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub items: usize,
    pub rows: usize,
    pub tiles_ready: usize,
    pub tiles_loading: usize,
    pub cache_bytes: usize,
    pub cache_peak_bytes: usize,
    pub painted: u64,
    pub generation: u64,
}

pub struct Gallery {
    pub model: Model,
    services: Services,
    last_wake: Option<f64>,
}

impl Gallery {
    /// A synthetic library of `n` items (deterministic; no network or credentials).
    pub fn fixture(n: usize) -> Self {
        let calendar = fixture::calendar();
        let items = fixture::library(n, &calendar);
        Self {
            model: Model::new(Source::Fixture, calendar, items),
            services: Services::new(),
            last_wake: None,
        }
    }

    /// The signed-in user's library; the engine starts in [`Gallery::start`].
    pub fn library(calendar: Calendar) -> Self {
        Self {
            model: Model::new(Source::Engine, calendar, Vec::new()),
            services: Services::new(),
            last_wake: None,
        }
    }

    /// Starts background work with the window's waker (`AppSpec::setup`).
    pub fn start(&mut self, waker: &Waker) {
        let events = self.services.start(self.model.source(), waker);
        for event in events {
            self.handle(event, None);
        }
    }

    /// Steps the model and runs the effects (and anything they bounce back). True when the view
    /// must run again.
    pub fn handle(&mut self, event: GalleryEvent, mut tx: Option<&mut Tx>) -> bool {
        let mut rebuild = false;
        let mut queue = vec![event];
        while let Some(event) = queue.pop() {
            let effects = step(&mut self.model, event);
            let (changed, more) = self.services.run(effects, tx.as_deref_mut());
            rebuild |= changed;
            queue.extend(more);
        }
        rebuild
    }

    /// `AppSpec::poll`: applies background results. False when nothing visible changed (decoded
    /// pixels reach their tiles without a view run).
    pub fn poll(&mut self, now: f64, tx: &mut Tx) -> bool {
        self.model.now = now;
        let mut rebuild = false;
        for event in self.services.drain() {
            rebuild |= self.handle(event, Some(tx));
        }
        if self.model.tiles.next_wake().is_some_and(|due| now >= due) {
            rebuild |= self.handle(GalleryEvent::Wake, Some(tx));
        }
        if self.model.jump != JumpState::Idle {
            rebuild |= self.handle(GalleryEvent::Frame, Some(tx));
        }
        match self.model.tiles.next_wake() {
            Some(due) if self.last_wake != Some(due) => {
                tx.wake_after(std::time::Duration::from_secs_f64((due - now).max(0.0)));
                self.last_wake = Some(due);
            }
            None => self.last_wake = None,
            _ => {}
        }
        rebuild
    }

    /// `App::on_rest`: drop to the idle pixel budget.
    pub fn rest(&mut self) {
        self.handle(GalleryEvent::Rest, None);
    }

    /// Scenes: open scrolled to `fraction` of the rows once they are laid out.
    pub fn jump_to(&mut self, fraction: f32) {
        self.model.jump = JumpState::Pending(fraction.clamp(0.0, 1.0));
    }

    /// Scenes & tests: show a cached fixture library in its sync-degraded state.
    pub fn set_sync_degraded(&mut self, message: impl Into<String>) {
        if !self.model.items.is_empty() {
            self.model.feed = FeedState::Failed {
                phase: FailedPhase::Sync,
                message: message.into(),
            };
        }
    }

    pub fn settled(&self) -> bool {
        self.model.settled() && self.services.decoding() == 0
    }

    pub fn screen(&self) -> Screen {
        match &self.model.feed {
            FeedState::SignedOut => Screen::SignedOut,
            FeedState::Connecting => Screen::Starting,
            FeedState::DecoderUnavailable(message) => Screen::Failed(format!("decode: {message}")),
            FeedState::Failed { phase, message } if self.model.items.is_empty() => {
                Screen::Failed(format!("{}: {message}", phase.label()))
            }
            FeedState::Failed {
                phase: phase @ (FailedPhase::Sync | FailedPhase::SyncedTimeline),
                message,
            } => Screen::Degraded(format!("{}: {message}", phase.label())),
            FeedState::Failed { phase, message } => Screen::Failed(format!("{}: {message}", phase.label())),
            _ => Screen::Grid,
        }
    }

    pub fn stats(&self) -> Stats {
        let m = &self.model;
        Stats {
            items: m.items.len(),
            rows: match &m.layout {
                machine::LayoutState::Measured(l) => l.rows.len(),
                machine::LayoutState::Unmeasured => 0,
            },
            tiles_ready: m.tiles.ready_count(),
            tiles_loading: m.loading(),
            cache_bytes: m.tiles.reserved,
            cache_peak_bytes: m.tiles.peak_bytes,
            painted: self.services.painted,
            generation: m.tiles.generation,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view;
    use ente_sync::auth::AuthState;
    use ente_sync::{Event as EngineEvent, Operation};
    use ente_ui::tokens::{Palette, space};
    use rune::{App, AppSpec, Env};

    fn files(n: i64) -> Vec<ente_store::File> {
        (1..=n)
            .map(|id| ente_store::File {
                id,
                title: format!("{id}.jpg"),
                creation_time: 1_764_590_400_000_000 - id * 1_000,
                kind: "image".into(),
                width: None,
                height: None,
                visibility: "visible".into(),
            })
            .collect()
    }

    struct SyncHarness {
        gallery: Gallery,
        queue: Vec<GalleryEvent>,
    }

    #[test]
    fn sync_failure_on_cached_timeline_renders_warning_and_clears_on_sync_done() {
        let spec = AppSpec {
            poll: Some(|h: &mut SyncHarness, now, tx| {
                let mut rebuild = h.gallery.poll(now, tx);
                for ev in std::mem::take(&mut h.queue) {
                    let fx = machine::step(&mut h.gallery.model, ev);
                    rebuild |= fx.iter().any(|e| matches!(e, machine::GalleryEffect::Rebuild));
                }
                rebuild
            }),
            ..AppSpec::new(
                "Gallery Test",
                space::WINDOW,
                || SyncHarness {
                    gallery: Gallery::library(fixture::calendar()),
                    queue: Vec::new(),
                },
                |h, cx| {
                    let p = Palette::for_dark(cx.system_dark());
                    view::view(
                        &h.gallery,
                        &p,
                        |h: &SyncHarness| &h.gallery,
                        |h: &mut SyncHarness| &mut h.gallery,
                    )
                },
            )
        };
        let mut rt = App::new(spec).headless_runtime(
            space::WINDOW,
            Env {
                system_dark: true,
                scale: 1.0,
            },
        );
        rt.state.queue.extend([
            GalleryEvent::Engine(EngineEvent::AuthChanged(AuthState::SignedIn {
                user_id: 1,
                resumed: false,
            })),
            GalleryEvent::Engine(EngineEvent::Timeline(files(4))),
            GalleryEvent::Engine(EngineEvent::Error {
                operation: Operation::Sync,
                message: "network timeout".into(),
            }),
        ]);
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);
        rt.frame(2.0 / 60.0);
        assert!(matches!(rt.state.gallery.screen(), Screen::Degraded(_)));
        assert!(rt.find("gallery-sync-error").is_some(), "warning banner should show");
        let (x, y) = rt.find("gallery-sync-retry").expect("retry button should show");
        assert!(rt.find(view::VIEWPORT).is_some(), "cached grid must remain visible");

        // Pushing Retry button runs Gallery::handle(RetrySync); with no live Engine it
        // attempts Command::Sync and receives an offline error from Services.
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(3.0 / 60.0);
        assert!(
            matches!(
                &rt.state.gallery.model.feed,
                FeedState::Failed {
                    phase: FailedPhase::Sync,
                    message,
                } if message == "the engine is not running"
            ),
            "clicking retry button should dispatch RetrySync -> Sync: {:?}",
            rt.state.gallery.model.feed
        );
        // Pure RetrySync transition goes straight into Syncing -> Screen::Grid.
        rt.state.queue.push(GalleryEvent::RetrySync);
        rt.frame(4.0 / 60.0);
        assert_eq!(rt.state.gallery.model.feed, FeedState::Syncing);
        assert_eq!(rt.state.gallery.screen(), Screen::Grid);
        assert!(rt.find("gallery-sync-error").is_none());

        // Also recovers directly via SyncDone -> synced Timeline, and Retry on SyncedTimeline
        // failure restarts Loading(Synced) cleanly.
        rt.state.queue.push(GalleryEvent::Engine(EngineEvent::Error {
            operation: Operation::Sync,
            message: "offline".into(),
        }));
        rt.frame(5.0 / 60.0);
        assert!(rt.find("gallery-sync-error").is_some());
        rt.state.queue.extend([
            GalleryEvent::Engine(EngineEvent::SyncDone(ente_store::Counts {
                collections: 1,
                files: 4,
                trash: 0,
            })),
            GalleryEvent::Engine(EngineEvent::Error {
                operation: Operation::Timeline,
                message: "db locked".into(),
            }),
        ]);
        rt.frame(6.0 / 60.0);
        assert!(matches!(
            rt.state.gallery.model.feed,
            FeedState::Failed {
                phase: FailedPhase::SyncedTimeline,
                ..
            }
        ));
        assert!(rt.find("gallery-sync-error").is_some());

        rt.state.queue.push(GalleryEvent::RetrySync);
        rt.frame(7.0 / 60.0);
        assert!(matches!(
            rt.state.gallery.model.feed,
            FeedState::Loading {
                purpose: machine::Purpose::Synced,
                offset: 0,
                ..
            }
        ));
        rt.state
            .queue
            .push(GalleryEvent::Engine(EngineEvent::Timeline(files(4))));
        rt.frame(8.0 / 60.0);
        assert_eq!(rt.state.gallery.screen(), Screen::Grid);
        assert!(rt.find("gallery-sync-error").is_none());
    }

    #[test]
    fn rejected_batch_arms_and_fires_retry_in_rune_poll_without_scroll() {
        let spec = AppSpec {
            poll: Some(|g: &mut Gallery, now, tx| g.poll(now, tx)),
            ..AppSpec::new(
                "Gallery Retry Test",
                space::WINDOW,
                || Gallery::fixture(20),
                |g, cx| {
                    let p = Palette::for_dark(cx.system_dark());
                    view::view(g, &p, |g| g, |g| g)
                },
            )
        };
        let mut rt = App::new(spec).headless_runtime(
            space::WINDOW,
            Env {
                system_dark: true,
                scale: 1.0,
            },
        );
        // `pool` is None (start not called), so VisibleRows' Decode submissions immediately reject
        // and leave tiles in Backoff { attempt: 1, due >= 0.05 }, which poll arms on `t = 0.02`.
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);
        rt.frame(1.0 / 60.0);
        assert!(rt.state.model.tiles.next_wake().is_some());
        assert!(
            rt.state
                .model
                .tiles
                .entries
                .values()
                .all(|t| matches!(t.state, TileState::Backoff { attempt: 1, .. }))
        );
        // Advance beyond the 50 ms backoff with zero scroll or completion events.
        rt.frame(0.06);
        assert!(
            rt.state
                .model
                .tiles
                .entries
                .values()
                .all(|t| matches!(t.state, TileState::Backoff { attempt: 2, .. }))
        );
    }
}
