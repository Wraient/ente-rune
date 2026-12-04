use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use ente_media::{Decoded, DropReason, Dropped, Job, JobSource, ManualDecodePool, Rgba, SubmitError};
use rune::Waker;

use super::*;
use crate::machine::TileState;
use crate::tile_events::{TileEffect, TileEvent, TileToken};
use crate::tiles::{MAX_BUDGET_DROPS, Tiles};
use crate::{Gallery, Screen};

#[test]
fn cancelling_a_queued_decode_reports_its_token() {
    let mut services = Services::new();
    services.set_executor_factory(|wake| Ok(ManualDecodePool::new(1, wake)));
    let waker: Waker = Arc::new(|| {});
    for event in services.start(Source::Fixture, &waker) {
        let _ = event;
    }
    let job = Job {
        id: 7,
        generation: 0,
        token: 3,
        target_px: 64,
        source: JobSource::Synthetic { seed: 7 },
    };
    let (_, events) = services.run(vec![GalleryEffect::Decode(job)], 0.0, None);
    assert!(events.is_empty(), "the pool accepts the first job: {events:?}");
    let (_, events) = services.run(
        vec![GalleryEffect::CancelDecodes {
            requests: vec![TileToken { id: 7, token: 3 }],
        }],
        0.0,
        None,
    );
    assert!(
        matches!(
            events.as_slice(),
            [GalleryEvent::Dropped {
                id: 7,
                generation: 0,
                token: 3,
                reason: DropReason::Cancelled,
            }]
        ),
        "dropping a queued job reports its exact token: {events:?}"
    );
}

/// Executor whose only job is to report dropped outcomes; it never delivers a result.
struct SilentExecutor {
    dropped: Arc<Mutex<Vec<Dropped>>>,
}

impl DecodeExecutor for SilentExecutor {
    fn set_wake(&self, _wake: Wake) {}
    fn set_generation(&self, _generation: u64) {}
    fn cancel(&self, _targets: &[(i64, u64)]) {}
    fn submit(&self, _job: Job) -> Result<(), SubmitError> {
        Ok(())
    }
    fn drain(&self) -> Vec<Decoded> {
        Vec::new()
    }
    fn busy(&self) -> usize {
        0
    }
    fn take_dropped(&self) -> Vec<Dropped> {
        std::mem::take(&mut *self.dropped.lock().unwrap())
    }
}

#[test]
fn drain_turns_dropped_outcomes_into_token_events() {
    let dropped = Arc::new(Mutex::new(vec![
        Dropped {
            id: 1,
            generation: 0,
            token: 11,
            reason: DropReason::Budget,
        },
        Dropped {
            id: 2,
            generation: 0,
            token: 12,
            reason: DropReason::Cancelled,
        },
    ]));
    let report = Arc::clone(&dropped);
    let mut services = Services::new();
    services.set_executor_factory(move |_wake| {
        Ok(SilentExecutor {
            dropped: Arc::clone(&report),
        })
    });
    let waker: Waker = Arc::new(|| {});
    for event in services.start(Source::Fixture, &waker) {
        let _ = event;
    }
    let events = services.drain();
    assert_eq!(events.len(), 2, "each dropped token is one event: {events:?}");
    assert!(matches!(
        &events[0],
        GalleryEvent::Dropped {
            id: 1,
            token: 11,
            reason: DropReason::Budget,
            ..
        }
    ));
    assert!(matches!(
        &events[1],
        GalleryEvent::Dropped {
            id: 2,
            token: 12,
            reason: DropReason::Cancelled,
            ..
        }
    ));
    assert!(services.drain().is_empty(), "outcomes are reported once");
}

#[test]
fn decode_pool_startup_failure_stops_engine_and_surfaces_failed_screen() {
    let mut gallery = Gallery::library(crate::fixture::calendar());
    gallery
        .services
        .set_executor_factory(|_| Err::<DecodePool, _>(std::io::Error::other("thread limit reached")));
    let waker: Waker = Arc::new(|| {});
    let events = gallery.services.start(gallery.model.source(), &waker);
    for event in events {
        gallery.handle(event, None);
    }
    assert!(matches!(gallery.services.engine, EngineState::Off));
    assert!(matches!(
        gallery.screen(),
        Screen::Failed {
            ref message,
            retryable: false,
        } if message.contains("thread limit reached")
    ));
    assert!(gallery.settled());

    gallery.handle(
        GalleryEvent::Resized {
            width: 1063.0,
            scale: 1.0,
        },
        None,
    );
    gallery.handle(GalleryEvent::VisibleRows(0..3), None);
    assert!(gallery.model.tiles.is_empty());
    assert!(gallery.settled());
}

#[test]
fn failing_custom_factory_is_kept_for_retry_instead_of_falling_back_to_default() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut services = Services::new();
    {
        let calls = Arc::clone(&calls);
        services.set_executor_factory(move |wake| {
            if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                Err::<ManualDecodePool, _>(std::io::Error::other("thread limit reached"))
            } else {
                Ok(ManualDecodePool::new(DECODE_QUEUE, wake))
            }
        });
    }
    let waker: Waker = Arc::new(|| {});
    // Fixture source keeps the engine out of the picture; only the executor slot matters.
    let events = services.start(Source::Fixture, &waker);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(events.iter().any(|e| matches!(e, GalleryEvent::DecoderUnavailable(_))));
    assert!(matches!(services.executor, ExecutorSlot::Custom(_)));

    let events = services.start(Source::Fixture, &waker);
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "retry must reuse the custom factory, never the default pool"
    );
    assert!(events.iter().any(|e| matches!(e, GalleryEvent::DecoderReady)));
    assert!(matches!(services.executor, ExecutorSlot::Started(_)));
}

#[test]
#[should_panic(expected = "decode executor factory cannot be installed after start")]
fn installing_a_factory_after_start_panics() {
    let mut services = Services::new();
    services.set_executor_factory(|wake| Ok(ManualDecodePool::new(DECODE_QUEUE, wake)));
    let waker: Waker = Arc::new(|| {});
    for event in services.start(Source::Fixture, &waker) {
        let _ = event;
    }
    services.set_executor_factory(|wake| Ok(ManualDecodePool::new(DECODE_QUEUE, wake)));
}

struct SilentCancelExecutor {
    accepted: AtomicBool,
    dropped: Mutex<Vec<Dropped>>,
}

impl DecodeExecutor for SilentCancelExecutor {
    fn set_wake(&self, _wake: Wake) {}
    fn set_generation(&self, _generation: u64) {}
    fn cancel(&self, targets: &[(i64, u64)]) {
        let Some(&(id, token)) = targets.first() else {
            return;
        };
        if self.accepted.swap(false, Ordering::SeqCst) {
            self.dropped.lock().unwrap().push(Dropped {
                id,
                generation: 0,
                token,
                reason: DropReason::Cancelled,
            });
        }
    }
    fn submit(&self, _job: Job) -> Result<(), SubmitError> {
        if self.accepted.swap(true, Ordering::SeqCst) {
            Err(SubmitError::Full)
        } else {
            Ok(())
        }
    }
    fn drain(&self) -> Vec<Decoded> {
        Vec::new()
    }
    fn busy(&self) -> usize {
        0
    }
    fn take_dropped(&self) -> Vec<Dropped> {
        std::mem::take(&mut *self.dropped.lock().unwrap())
    }
}

impl Default for SilentCancelExecutor {
    fn default() -> Self {
        Self {
            accepted: AtomicBool::new(false),
            dropped: Mutex::new(Vec::new()),
        }
    }
}

#[test]
fn a_silently_cancelled_executor_job_reports_its_token() {
    // An executor that accepts a job, refuses another, then silently drops the accepted job
    // must report that exact token; the outcome can retry a held payload.
    let mut services = Services::new();
    services.set_executor_factory(|_wake| Ok(SilentCancelExecutor::default()));
    let waker: Waker = Arc::new(|| {});
    for event in services.start(Source::Fixture, &waker) {
        let _ = event;
    }
    let job = |id: i64| Job {
        id,
        generation: 0,
        token: id as u64,
        target_px: 64,
        source: JobSource::Synthetic { seed: id as u64 },
    };
    let (_, events) = services.run(vec![GalleryEffect::Decode(job(1))], 0.0, None);
    assert!(events.is_empty(), "first submit accepted");
    let (_, events) = services.run(vec![GalleryEffect::Decode(job(2))], 0.0, None);
    assert!(
        matches!(events.as_slice(), [GalleryEvent::DecodeFull { .. }]),
        "second submit is backpressure: {events:?}"
    );
    let (_, events) = services.run(
        vec![GalleryEffect::CancelDecodes {
            requests: vec![TileToken { id: 1, token: 1 }],
        }],
        0.0,
        None,
    );
    assert!(
        matches!(
            events.as_slice(),
            [GalleryEvent::Dropped {
                id: 1,
                generation: 0,
                token: 1,
                reason: DropReason::Cancelled,
            }]
        ),
        "a silent cancel must report its exact token: {events:?}"
    );
    assert!(services.drain().is_empty(), "capacity is taken once");

    // The reported slot is what retries a still-visible held tile and lets it finish.
    let mut tiles = Tiles::new(Source::Engine);
    let fx = tiles.step(
        0.0,
        TileEvent::Viewport {
            visible: vec![1],
            ring: Vec::new(),
            target_px: 64,
        },
    );
    let token = fx
        .iter()
        .find_map(|effect| match effect {
            TileEffect::RequestThumbnails { requests, .. } => requests.first().map(|r| r.token),
            _ => None,
        })
        .expect("held-tile fixture requests its thumbnail");
    tiles.step(
        0.0,
        TileEvent::ThumbReady {
            id: 1,
            generation: 0,
            token,
            jpeg: vec![0; 32],
        },
    );
    tiles.step(
        0.0,
        TileEvent::DecodeFull {
            generation: 0,
            requests: vec![TileToken { id: 1, token }],
        },
    );
    let fx = tiles.step(
        0.0,
        TileEvent::Dropped {
            id: 0,
            generation: 0,
            token: u64::MAX,
            reason: DropReason::Cancelled,
        },
    );
    assert!(
        fx.iter()
            .any(|e| matches!(e, TileEffect::Decode(job) if job.token == token)),
        "the reported capacity retries the held payload"
    );
    tiles.step(
        0.0,
        TileEvent::Decoded {
            id: 1,
            generation: 0,
            token,
            result: Ok(Rgba {
                width: 64,
                height: 64,
                pixels: vec![0; 64 * 64 * 4],
            }),
        },
    );
    assert!(matches!(
        tiles.get(&1).map(|t| &t.state),
        Some(crate::machine::TileState::Ready { .. })
    ));
}

/// Executor that accepts every job and immediately reports it as a `Budget` drop, never
/// delivering a decode. Models an executor whose result budget is permanently exhausted for
/// this item.
struct AlwaysBudgetDrop {
    submissions: Arc<AtomicUsize>,
    dropped: Mutex<Vec<Dropped>>,
}

impl DecodeExecutor for AlwaysBudgetDrop {
    fn set_wake(&self, _wake: Wake) {}
    fn set_generation(&self, _generation: u64) {}
    fn cancel(&self, _targets: &[(i64, u64)]) {}
    fn submit(&self, job: Job) -> Result<(), SubmitError> {
        self.submissions.fetch_add(1, Ordering::SeqCst);
        self.dropped.lock().unwrap().push(Dropped {
            id: job.id,
            generation: job.generation,
            token: job.token,
            reason: DropReason::Budget,
        });
        Ok(())
    }
    fn drain(&self) -> Vec<Decoded> {
        Vec::new()
    }
    fn busy(&self) -> usize {
        0
    }
    fn take_dropped(&self) -> Vec<Dropped> {
        std::mem::take(&mut *self.dropped.lock().unwrap())
    }
}

#[test]
fn a_persistently_budget_dropping_executor_bounds_refetches_and_fails_the_tile() {
    let submissions = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&submissions);
    let mut gallery = Gallery::fixture(1).with_decode_executor(move |_wake| {
        Ok(AlwaysBudgetDrop {
            submissions: Arc::clone(&count),
            dropped: Mutex::new(Vec::new()),
        })
    });
    let waker: Waker = Arc::new(|| {});
    gallery.start(&waker);
    gallery.handle(
        GalleryEvent::Resized {
            width: 1063.0,
            scale: 1.0,
        },
        None,
    );
    gallery.handle(GalleryEvent::VisibleRows(0..3), None);
    assert_eq!(
        submissions.load(Ordering::SeqCst),
        1,
        "the visible tile starts exactly one decode"
    );

    let mut rounds = 0;
    loop {
        let events = gallery.services.drain();
        if events.is_empty() {
            break;
        }
        for event in events {
            gallery.handle(event, None);
        }
        rounds += 1;
        assert!(rounds <= 16, "drop handling did not quiesce after {rounds} rounds");
    }
    assert_eq!(
        submissions.load(Ordering::SeqCst),
        usize::from(MAX_BUDGET_DROPS),
        "a persistently under-budget executor must get a bounded number of decodes"
    );
    assert!(
        matches!(gallery.model.tiles.get(&1).map(|t| &t.state), Some(TileState::Failed)),
        "the tile must end terminal, not retry forever"
    );
    assert_eq!(gallery.model.tiles.pending(), 0);
    assert!(gallery.model.tiles.next_wake().is_none());
}
