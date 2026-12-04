use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use ente_media::{Decoded, Job, JobSource, ManualDecodePool, SubmitError};
use rune::Waker;

use super::*;
use crate::tile_events::TileToken;
use crate::{Gallery, Screen};

#[test]
fn cancelling_a_queued_decode_reports_capacity_for_a_held_payload() {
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
        matches!(events.as_slice(), [GalleryEvent::DecodeCapacity { slots: 1 }]),
        "dropping a queued job must hand its slot to a held payload: {events:?}"
    );
}

/// Executor whose only job is to report silent capacity; it never delivers a result.
struct SilentExecutor {
    freed: Arc<AtomicUsize>,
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
    fn take_freed(&self) -> usize {
        self.freed.swap(0, Ordering::SeqCst)
    }
}

#[test]
fn drain_turns_silent_completions_into_decode_capacity() {
    let freed = Arc::new(AtomicUsize::new(0));
    let report = Arc::clone(&freed);
    let mut services = Services::new();
    services.set_executor_factory(move |_wake| {
        Ok(SilentExecutor {
            freed: Arc::clone(&report),
        })
    });
    let waker: Waker = Arc::new(|| {});
    for event in services.start(Source::Fixture, &waker) {
        let _ = event;
    }
    freed.store(2, Ordering::SeqCst);
    let events = services.drain();
    assert!(
        matches!(events.as_slice(), [GalleryEvent::DecodeCapacity { slots: 2 }]),
        "silent completions must be offered to held payloads: {events:?}"
    );
    assert!(services.drain().is_empty(), "capacity is reported once");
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
