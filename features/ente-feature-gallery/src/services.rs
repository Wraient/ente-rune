//! Runs the effects `machine::step` returns: engine commands, decode jobs, pixel hand-off and
//! scroll requests. Results come back as events through `Gallery::poll`.

use ente_media::{DecodeExecutor, DecodePool, Wake};
use ente_sync::{Command, Config, Engine, Operation};
use rune::{Tx, Waker};

use crate::machine::{GalleryEffect, GalleryEvent, PAGE, Source};

/// Decode threads: thumbnails are small, and the UI and sync threads need cores too.
const DECODE_WORKERS: usize = 2;
/// Queued decode jobs; well above the most a single engine batch can hold (`tiles::MAX_PENDING`).
pub const DECODE_QUEUE: usize = 512;

type MakeExecutor = Box<dyn FnOnce(Wake) -> std::io::Result<Box<dyn DecodeExecutor>> + Send>;

/// The engine connection, if this gallery shows the real library.
pub enum EngineState {
    /// Fixture libraries, and every gallery before `start`.
    Off,
    Running(Engine),
    /// `Engine::start` itself failed (no application directories); shown as a failed feed.
    Unavailable,
}

pub struct Services {
    pub engine: EngineState,
    executor: Option<Box<dyn DecodeExecutor>>,
    make_executor: Option<MakeExecutor>,
    waker: Option<Waker>,
    /// Tiles painted since start: tools report time to first thumbnails from it.
    pub painted: u64,
}

impl Services {
    pub fn new() -> Self {
        Self {
            engine: EngineState::Off,
            executor: None,
            make_executor: None,
            waker: None,
            painted: 0,
        }
    }

    /// Overrides the decode executor constructed on [`Self::start`]. Production leaves this unset
    /// and starts [`DecodePool`]; tests inject [`ente_media::ManualDecodePool`].
    pub fn set_executor_factory<E, F>(&mut self, make: F)
    where
        E: DecodeExecutor + 'static,
        F: FnOnce(Wake) -> std::io::Result<E> + Send + 'static,
    {
        self.make_executor = Some(Box::new(move |wake| Ok(Box::new(make(wake)?))));
    }

    /// Starts the decode pool and, for the real library, the engine. Called from the app's
    /// setup with the window's waker; background results wake it. Returns events to feed back.
    pub fn start(&mut self, source: Source, waker: &Waker) -> Vec<GalleryEvent> {
        match self.make_executor.take() {
            Some(make) => self.start_with_boxed(source, waker, make),
            None => self.start_with(source, waker, |wake| {
                DecodePool::new(DECODE_WORKERS, DECODE_QUEUE, wake)
            }),
        }
    }

    pub(crate) fn start_with<E, F>(&mut self, source: Source, waker: &Waker, make_pool: F) -> Vec<GalleryEvent>
    where
        E: DecodeExecutor + 'static,
        F: FnOnce(Wake) -> std::io::Result<E>,
    {
        self.start_with_boxed(source, waker, |wake| Ok(Box::new(make_pool(wake)?)))
    }

    fn start_with_boxed(
        &mut self,
        source: Source,
        waker: &Waker,
        make_pool: impl FnOnce(Wake) -> std::io::Result<Box<dyn DecodeExecutor>>,
    ) -> Vec<GalleryEvent> {
        let mut events = Vec::new();
        let wake: Wake = waker.clone();
        self.waker = Some(wake.clone());
        let mut pool_ready = self.executor.is_some();
        match &self.executor {
            Some(pool) => pool.set_wake(wake.clone()),
            None => match make_pool(wake.clone()) {
                Ok(pool) => {
                    self.executor = Some(pool);
                    pool_ready = true;
                    events.push(GalleryEvent::DecoderReady);
                }
                Err(e) => events.push(GalleryEvent::DecoderUnavailable(e.to_string())),
            },
        }
        if pool_ready && source == Source::Engine && matches!(self.engine, EngineState::Off) {
            match Config::standard().and_then(|config| Engine::start(config, wake)) {
                Ok(engine) => self.engine = EngineState::Running(engine),
                Err(e) => {
                    self.engine = EngineState::Unavailable;
                    let message = if e.downcast_ref::<ente_sync::AlreadyRunning>().is_some() {
                        "another Ente Photos instance is already running".to_string()
                    } else {
                        e.to_string()
                    };
                    events.push(failure(Operation::Engine, message));
                }
            }
        }
        events
    }

    /// Background results since the last call: engine events, then finished decodes.
    pub fn drain(&mut self) -> Vec<GalleryEvent> {
        let mut out = Vec::new();
        if let EngineState::Running(engine) = &self.engine {
            out.extend(engine.drain_events().into_iter().map(GalleryEvent::Engine));
        }
        if let Some(pool) = &self.executor {
            out.extend(pool.drain().into_iter().map(GalleryEvent::Decoded));
        }
        out
    }

    /// Decode jobs queued or running.
    pub fn decoding(&self) -> usize {
        self.executor.as_deref().map_or(0, DecodeExecutor::busy)
    }

    /// Runs queued decode work synchronously when backed by a manual executor; returns how many
    /// jobs ran (always `0` for background pools).
    pub fn drive_decodes(&self) -> usize {
        self.executor.as_deref().map_or(0, DecodeExecutor::drive)
    }

    /// Runs `effects`. Returns whether the view must run again, and events for work that could
    /// not be queued.
    pub fn run(&mut self, effects: Vec<GalleryEffect>, now: f64, mut tx: Option<&mut Tx>) -> (bool, Vec<GalleryEvent>) {
        let mut rebuild = false;
        let mut events = Vec::new();
        for effect in effects {
            match effect {
                GalleryEffect::LoadTimeline { offset } => {
                    if let Err(e) = self.send(Command::LoadTimeline { limit: PAGE, offset }) {
                        events.push(failure(Operation::Timeline, e));
                    }
                }
                GalleryEffect::Sync => {
                    if let Err(e) = self.send(Command::Sync) {
                        events.push(failure(Operation::Sync, e));
                    }
                }
                GalleryEffect::RequestThumbnails { ids, generation } => {
                    let command = Command::RequestThumbnails {
                        ids: ids.clone(),
                        priority: 1,
                        generation,
                    };
                    if self.send(command).is_err() {
                        events.push(GalleryEvent::RequestFailed { ids, generation });
                    }
                }
                GalleryEffect::CancelThumbnails { generation } => {
                    // A full queue only delays cancellation: the next request carries the
                    // generation, and the engine drops older results on drain regardless.
                    let _ = self.send(Command::CancelThumbnails { generation });
                }
                GalleryEffect::Decode(job) => {
                    let (id, generation) = (job.id, job.generation);
                    match self.executor.as_ref() {
                        Some(pool) => match pool.submit(job) {
                            Ok(()) => {}
                            Err(ente_media::SubmitError::TooLarge) => {
                                events.push(GalleryEvent::Decoded(ente_media::Decoded {
                                    id,
                                    generation,
                                    result: Err(ente_media::DecodeError::TooLarge),
                                }));
                            }
                            Err(ente_media::SubmitError::Full) => {
                                events.push(GalleryEvent::DecodeFull {
                                    ids: vec![id],
                                    generation,
                                });
                            }
                            Err(ente_media::SubmitError::Stale) => {}
                        },
                        None => events.push(GalleryEvent::DecodeRejected {
                            ids: vec![id],
                            generation,
                        }),
                    }
                }
                GalleryEffect::DecodeGeneration(generation) => {
                    if let Some(pool) = &self.executor {
                        pool.set_generation(generation);
                    }
                }
                GalleryEffect::Paint { pixels, image } => {
                    pixels.set(image.width, image.height, image.pixels);
                    self.painted += 1;
                }
                GalleryEffect::ScrollTo { key } => {
                    if let Some(tx) = tx.as_deref_mut() {
                        tx.scroll_key_to(key, 0.0);
                    }
                }
                GalleryEffect::WakeAt(due) => {
                    if let Some(tx) = tx.as_deref_mut() {
                        tx.wake_after(std::time::Duration::from_secs_f64((due - now).max(0.0)));
                    } else if let Some(waker) = &self.waker {
                        waker();
                    }
                }
                GalleryEffect::Rebuild => rebuild = true,
            }
        }
        (rebuild, events)
    }

    fn send(&self, command: Command) -> Result<(), String> {
        match &self.engine {
            EngineState::Running(engine) => engine.send(command).map_err(|e| e.to_string()),
            EngineState::Off | EngineState::Unavailable => Err("the engine is not running".into()),
        }
    }
}

impl Default for Services {
    fn default() -> Self {
        Self::new()
    }
}

fn failure(operation: Operation, error: impl std::fmt::Display) -> GalleryEvent {
    GalleryEvent::Engine(ente_sync::Event::Error {
        operation,
        message: error.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::{Gallery, Screen};

    #[test]
    fn decode_pool_startup_failure_stops_engine_and_surfaces_failed_screen() {
        let mut gallery = Gallery::library(crate::fixture::calendar());
        let waker: Waker = Arc::new(|| {});
        let events = gallery.services.start_with(gallery.model.source(), &waker, |_| {
            Err::<DecodePool, _>(std::io::Error::other("thread limit reached"))
        });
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
}
