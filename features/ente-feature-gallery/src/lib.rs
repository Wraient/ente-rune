//! The Photos "All" timeline: a date-grouped, virtualized thumbnail grid over the real library
//! (through `ente_sync::Engine`) or a synthetic `--fixture` library.
//!
//! Shape: [`machine`] holds the explicit state machines and the pure `step`; [`services`] runs
//! their effects; [`view`] draws the model; [`Gallery`] ties them together for the app.

#![forbid(unsafe_code)]

pub mod calendar_clock;
pub mod dates;
pub mod fixture;
pub mod layout;
pub mod machine;
pub mod scrubber;
pub mod scrubber_view;
pub mod services;
pub mod tile_events;
pub mod tiles;
pub mod timeline;
pub mod view;

use jiff::civil::Date;
use rune::{Tx, Waker};

use dates::Calendar;
#[cfg(test)]
use machine::TileState;
use machine::{FailedPhase, FeedState, GalleryEvent, JumpState, Model, Source, step};
use scrubber::ScrollLive;
use services::Services;

/// One timeline entry: a file id, its timeline sort key and the local day it was taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Item {
    pub id: i64,
    /// Epoch microseconds; the timeline orders newest first, then id descending.
    pub creation_time: i64,
    pub day: Date,
}

/// What the app shell shows in the content area.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Screen {
    /// The timeline grid (possibly still empty while the first page loads).
    Grid,
    /// Sync failed while cached items remain available; show an unobtrusive warning over the grid.
    Degraded(String),
    /// The library is loaded and has nothing in it.
    Empty,
    /// No session; sign-in arrives in S3.
    SignedOut,
    /// An empty-cache load or sync is in flight: shows the loading skeleton, never the
    /// welcome card. This is broader than the official first-login-only loading flag.
    Starting,
    /// No cached items can be shown for this failure; `retryable` offers Retry for sync and
    /// post-sync timeline failures while keeping terminal errors message-only.
    Failed { message: String, retryable: bool },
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
    /// What the scrubber and back-to-top draw from as the list scrolls.
    pub scroll: ScrollLive,
    services: Services,
}

impl Gallery {
    /// A synthetic library of `n` items (deterministic; no network or credentials).
    pub fn fixture(n: usize) -> Self {
        let calendar = fixture::calendar();
        let items = fixture::library(n, &calendar);
        Self {
            model: Model::new(Source::Fixture, calendar, items),
            scroll: ScrollLive::default(),
            services: Services::new(),
        }
    }

    /// The signed-in user's library; the engine starts in [`Gallery::start`].
    pub fn library(calendar: Calendar) -> Self {
        Self {
            model: Model::new(Source::Engine, calendar, Vec::new()),
            scroll: ScrollLive::default(),
            services: Services::new(),
        }
    }

    /// Injects a custom decode executor factory before [`Self::start`] runs. The factory is
    /// `Fn` so a failed start keeps it and a retry reuses it; installing after `start` panics.
    pub fn with_decode_executor<E, F>(mut self, make: F) -> Self
    where
        E: ente_media::DecodeExecutor + 'static,
        F: Fn(ente_media::Wake) -> std::io::Result<E> + Send + 'static,
    {
        self.services.set_executor_factory(make);
        self
    }

    /// Uses a zero-thread [`ente_media::ManualDecodePool`] so tests can drive decode completion
    /// deterministically via [`Self::drive_decodes`].
    pub fn with_manual_decoder(self) -> Self {
        self.with_decode_executor(|wake| Ok(ente_media::ManualDecodePool::new(services::DECODE_QUEUE, wake)))
    }

    /// Runs queued decode jobs synchronously when backed by a manual executor; returns how many
    /// jobs ran (always `0` for background pools).
    pub fn drive_decodes(&self) -> usize {
        self.services.drive_decodes()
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
            if tx.is_none() && effects.iter().any(|e| matches!(e, machine::GalleryEffect::WakeAt(_))) {
                self.model.tiles.disarm_wake();
            }
            let (changed, more) = self.services.run(effects, self.model.now, tx.as_deref_mut());
            rebuild |= changed;
            queue.extend(more);
        }
        rebuild
    }

    /// `AppSpec::poll`: applies background results. False when nothing visible changed (decoded
    /// pixels reach their tiles without a view run). Time-based live tweens (the scrubber's
    /// 250 ms opacity fade) need no poll work; a pending scene focus is asked for here.
    pub fn poll(&mut self, now: f64, tx: &mut Tx) -> bool {
        self.model.now = now;
        let mut rebuild = self.scroll.take_pill_dirty();
        if self.scroll.take_focus_request() {
            tx.focus("scrubber-thumb", true);
            rebuild = true;
        }
        for event in self.services.drain() {
            rebuild |= self.handle(event, Some(tx));
        }
        if self.model.tiles.next_wake().is_some_and(|due| now >= due) {
            rebuild |= self.handle(GalleryEvent::Wake, Some(tx));
        }
        if self.model.jump != JumpState::Idle {
            rebuild |= self.handle(GalleryEvent::Frame, Some(tx));
        }
        if let Some(due) = self.model.tiles.pending_wake(now) {
            tx.wake_after(std::time::Duration::from_secs_f64((due - now).max(0.0)));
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
            // Intentional difference: every empty-cache load/sync uses the skeleton here.
            // The official `isFirstLoad` is first-login only, then cleared after the pull:
            // web/apps/photos/src/components/gallery/hooks/use-gallery-library.ts:171,221
            // at ente 82415ed. Returning empty libraries/offline welcome differ (ledger).
            FeedState::Loading { .. } | FeedState::Syncing if self.model.items.is_empty() => Screen::Starting,
            FeedState::DecoderUnavailable(message) => Screen::Failed {
                message: format!("decode: {message}"),
                retryable: false,
            },
            FeedState::Failed {
                phase: phase @ (FailedPhase::Sync | FailedPhase::SyncedTimeline),
                message,
            } if !self.model.items.is_empty() => Screen::Degraded(format!("{}: {message}", phase.label())),
            FeedState::Failed { phase, message } => Screen::Failed {
                message: format!("{}: {message}", phase.label()),
                retryable: matches!(phase, FailedPhase::Sync | FailedPhase::SyncedTimeline),
            },
            FeedState::Live if self.model.items.is_empty() => Screen::Empty,
            FeedState::Live | FeedState::Loading { .. } | FeedState::Syncing => Screen::Grid,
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
            cache_bytes: m.tiles.reserved(),
            cache_peak_bytes: m.tiles.peak_bytes,
            painted: self.services.painted,
            generation: m.tiles.generation(),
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
                        scrubber::Overlays {
                            scrubber: false,
                            back_to_top: false,
                        },
                        ente_ui::tokens::Width::Wide,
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
                    view::view(
                        g,
                        &p,
                        |g| g,
                        |g| g,
                        scrubber::Overlays {
                            scrubber: false,
                            back_to_top: false,
                        },
                        ente_ui::tokens::Width::Wide,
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
        // `pool` is None (start not called), so VisibleRows' Decode submissions immediately reject
        // and leave tiles in Backoff { attempt: 1, due >= 0.05 }, which poll arms on `t = 0.02`.
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);
        rt.frame(1.0 / 60.0);
        let first_wake = rt.wake_deadline().expect("retry must schedule a host wake in Rune");
        assert!(rt.state.model.tiles.next_wake().is_some());
        assert!(
            rt.state
                .model
                .tiles
                .iter()
                .all(|(_, t)| matches!(t.state, TileState::Backoff { attempt: 1, .. }))
        );
        // Advance beyond the 50 ms backoff with zero scroll or completion events.
        rt.frame(0.06);
        assert!(
            rt.state
                .model
                .tiles
                .iter()
                .all(|(_, t)| matches!(t.state, TileState::Backoff { attempt: 2, .. }))
        );
        let second_wake = rt.wake_deadline().expect("second backoff must arm a later host wake");
        assert!(second_wake > first_wake);
    }

    #[test]
    fn burst_of_300_ready_answers_never_moves_a_visible_tile_toward_failed() {
        use std::sync::Arc;

        // Same day so all 300 items sit in 60 tile rows (62 rows total) and are visible at once.
        let batch_files: Vec<ente_store::File> = (1..=300)
            .map(|id| ente_store::File {
                id,
                title: format!("{id}.jpg"),
                creation_time: 1_764_590_400_000_000,
                kind: "image".into(),
                width: None,
                height: None,
                visibility: "visible".into(),
            })
            .collect();
        let jpeg = ente_media::synthetic::jpeg(1);

        // Route Decode/DecodeGeneration/Paint through real Services + ManualDecodePool while stubbing
        // only the network Engine's RequestThumbnails queue.
        fn dispatch(
            model: &mut Model,
            services: &mut Services,
            pending_fetches: &mut Vec<(i64, u64, u64)>,
            event: GalleryEvent,
        ) {
            let mut queue = vec![event];
            while let Some(ev) = queue.pop() {
                let mut local = Vec::new();
                for fx in step(model, ev) {
                    match fx {
                        machine::GalleryEffect::RequestThumbnails { requests, generation } => {
                            pending_fetches.extend(requests.into_iter().map(|r| (r.id, generation, r.token)));
                        }
                        machine::GalleryEffect::CancelThumbnails { .. }
                        | machine::GalleryEffect::LoadTimeline { .. }
                        | machine::GalleryEffect::Sync => {}
                        other => local.push(other),
                    }
                }
                let (_, more) = services.run(local, model.now, None);
                queue.extend(more);
            }
        }

        for (scale, expect_full) in [(0.75f32, false), (1.0f32, true)] {
            let waker: Waker = Arc::new(|| {});
            let mut model = Model::new(Source::Engine, fixture::calendar(), Vec::new());
            let mut services = Services::new();
            services.set_executor_factory(|wake| Ok(ente_media::ManualDecodePool::new(512, wake)));
            for ev in services.start(Source::Fixture, &waker) {
                dispatch(&mut model, &mut services, &mut Vec::new(), ev);
            }
            let mut pending_fetches = Vec::new();
            dispatch(
                &mut model,
                &mut services,
                &mut pending_fetches,
                GalleryEvent::Engine(EngineEvent::AuthChanged(AuthState::SignedIn {
                    user_id: 1,
                    resumed: true,
                })),
            );
            dispatch(
                &mut model,
                &mut services,
                &mut pending_fetches,
                GalleryEvent::Engine(EngineEvent::Timeline(batch_files.clone())),
            );
            dispatch(
                &mut model,
                &mut services,
                &mut pending_fetches,
                GalleryEvent::Resized { width: 1063.0, scale },
            );
            dispatch(
                &mut model,
                &mut services,
                &mut pending_fetches,
                GalleryEvent::VisibleRows(0..62),
            );

            // Deliver all 300 ThumbnailReady answers in a burst before draining the pool.
            let mut sent = 0usize;
            while sent < 300 {
                let batch = std::mem::take(&mut pending_fetches);
                assert!(!batch.is_empty(), "stalled after {sent}/300 ready answers");
                for (id, generation, token) in batch {
                    dispatch(
                        &mut model,
                        &mut services,
                        &mut pending_fetches,
                        GalleryEvent::Engine(EngineEvent::ThumbnailReady {
                            id,
                            generation,
                            token,
                            jpeg: jpeg.clone(),
                        }),
                    );
                    sent += 1;
                }
            }

            let saw_backpressure = model
                .tiles
                .iter()
                .any(|(_, t)| matches!(t.state, TileState::Backoff { .. } | TileState::DecodeHeld { .. }));
            if !expect_full {
                assert!(
                    !saw_backpressure,
                    "192px burst of 300 (~42 MiB) should fit in pool without backpressure"
                );
            } else {
                assert!(
                    saw_backpressure,
                    "256px burst of 300 (75 MiB) should trigger DecodePool::Full"
                );
            }

            for _ in 0..20 {
                for (_, tile) in model.tiles.iter() {
                    match &tile.state {
                        TileState::Failed => panic!("visible tile failed after burst"),
                        TileState::Requested { attempt, .. }
                        | TileState::DecodeHeld { attempt, .. }
                        | TileState::Decoding { attempt, .. }
                        | TileState::Deferred { attempt }
                        | TileState::Backoff { attempt, .. } => {
                            assert_eq!(*attempt, 0, "pool backpressure incremented attempt: {:?}", tile.state);
                        }
                        TileState::Ready { .. } => {}
                    }
                }
                services.drive_decodes();
                assert_eq!(services.decoding(), 0);
                for ev in services.drain() {
                    dispatch(&mut model, &mut services, &mut pending_fetches, ev);
                }
                if model.loading() == 0 {
                    break;
                }
                if let Some(due) = model.tiles.next_wake() {
                    model.now = model.now.max(due);
                    dispatch(&mut model, &mut services, &mut pending_fetches, GalleryEvent::Wake);
                    let batch = std::mem::take(&mut pending_fetches);
                    for (id, generation, token) in batch {
                        dispatch(
                            &mut model,
                            &mut services,
                            &mut pending_fetches,
                            GalleryEvent::Engine(EngineEvent::ThumbnailReady {
                                id,
                                generation,
                                token,
                                jpeg: jpeg.clone(),
                            }),
                        );
                    }
                }
            }

            assert_eq!(model.tiles.ready_count(), 300, "scale={scale}");
            assert_eq!(model.loading(), 0, "scale={scale}");
        }
    }

    #[test]
    fn empty_cache_sync_failure_offers_retry_while_terminal_errors_do_not() {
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
                "Gallery Empty Retry Test",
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
                        scrubber::Overlays {
                            scrubber: false,
                            back_to_top: false,
                        },
                        ente_ui::tokens::Width::Wide,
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
        // Terminal Connect error stays message-only (no Retry action).
        rt.state.queue.push(GalleryEvent::Engine(EngineEvent::Error {
            operation: Operation::Engine,
            message: "db failed".into(),
        }));
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);
        assert!(matches!(
            rt.state.gallery.screen(),
            Screen::Failed { retryable: false, .. }
        ));
        assert!(rt.find("gallery-message").is_some());
        assert!(
            rt.find("gallery-sync-retry").is_none(),
            "terminal Connect error must not offer retry"
        );

        // Cached timeline empty + first sync fails -> retryable Screen::Failed with Retry button.
        rt.state.gallery = Gallery::library(fixture::calendar());
        rt.state.queue.extend([
            GalleryEvent::Engine(EngineEvent::AuthChanged(AuthState::SignedIn {
                user_id: 1,
                resumed: false,
            })),
            GalleryEvent::Engine(EngineEvent::Timeline(Vec::new())),
            GalleryEvent::Engine(EngineEvent::Error {
                operation: Operation::Sync,
                message: "network timeout".into(),
            }),
        ]);
        rt.frame(2.0 / 60.0);
        assert!(matches!(
            rt.state.gallery.screen(),
            Screen::Failed { retryable: true, .. }
        ));
        assert!(rt.find("gallery-message").is_some());
        let (x, y) = rt
            .find("gallery-sync-retry")
            .expect("empty-cache sync failure must offer retry button");

        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(3.0 / 60.0);
        assert!(matches!(
            &rt.state.gallery.model.feed,
            FeedState::Failed {
                phase: FailedPhase::Sync,
                message,
            } if message == "the engine is not running"
        ));

        // Post-sync timeline failure with empty cache is also retryable and recovers on Synced Timeline.
        rt.state.queue.extend([
            GalleryEvent::Engine(EngineEvent::SyncDone(ente_store::Counts {
                collections: 1,
                files: 2,
                trash: 0,
            })),
            GalleryEvent::Engine(EngineEvent::Error {
                operation: Operation::Timeline,
                message: "db locked".into(),
            }),
        ]);
        rt.frame(4.0 / 60.0);
        assert!(matches!(
            rt.state.gallery.screen(),
            Screen::Failed { retryable: true, .. }
        ));
        assert!(rt.find("gallery-sync-retry").is_some());

        rt.state.queue.push(GalleryEvent::RetrySync);
        rt.state
            .queue
            .push(GalleryEvent::Engine(EngineEvent::Timeline(files(2))));
        rt.frame(5.0 / 60.0);
        assert_eq!(rt.state.gallery.screen(), Screen::Grid);
        assert!(rt.find("gallery-sync-retry").is_none());
    }

    #[test]
    fn manual_decoder_drives_gallery_to_settled_without_background_threads() {
        let spec = AppSpec {
            setup: Some(|g: &mut Gallery, waker| g.start(&waker)),
            poll: Some(|g: &mut Gallery, now, tx| g.poll(now, tx)),
            ..AppSpec::new(
                "Gallery Manual Decode Test",
                space::WINDOW,
                || Gallery::fixture(12).with_manual_decoder(),
                |g, cx| {
                    let p = Palette::for_dark(cx.system_dark());
                    view::view(
                        g,
                        &p,
                        |g| g,
                        |g| g,
                        scrubber::Overlays {
                            scrubber: false,
                            back_to_top: false,
                        },
                        ente_ui::tokens::Width::Wide,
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
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);
        assert!(!rt.state.settled());
        assert_eq!(rt.state.services.decoding(), 12);

        assert_eq!(rt.state.drive_decodes(), 12);
        assert_eq!(rt.state.services.decoding(), 0);
        assert!(!rt.state.settled(), "results still wait for poll()");

        // Decodes drain through poll; the time-based opacity tween needs no poll work.
        for _ in 0..60 {
            rt.frame(1.0 / 60.0);
            if rt.state.settled() {
                break;
            }
        }
        assert!(rt.state.settled());
        assert_eq!(rt.state.stats().tiles_ready, 12);
        assert_eq!(rt.state.stats().painted, 12);
    }
}

#[cfg(test)]
mod empty_tests;
#[cfg(test)]
mod scrubber_probe_tests;
#[cfg(test)]
mod scrubber_tests;

#[cfg(test)]
mod thumb_saturation_tests;
