//! Runs the effects `machine::step` returns: engine commands, decode jobs, pixel hand-off and
//! scroll requests. Results come back as events through `Gallery::poll`.

use std::sync::Arc;

use ente_media::DecodePool;
use ente_sync::{Command, Config, Engine};
use rune::{Tx, Waker};

use crate::machine::{GalleryEffect, GalleryEvent, PAGE, Source};

/// Decode threads: thumbnails are small, and the UI and sync threads need cores too.
const DECODE_WORKERS: usize = 2;
/// Queued decode jobs; well above the most a viewport wants (`machine::MAX_WANTED`).
const DECODE_QUEUE: usize = 512;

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
    pool: Option<DecodePool>,
    /// Tiles painted since start: tools report time to first thumbnails from it.
    pub painted: u64,
}

impl Services {
    pub fn new() -> Self {
        Self {
            engine: EngineState::Off,
            pool: None,
            painted: 0,
        }
    }

    /// Starts the decode pool and, for the real library, the engine. Called from the app's
    /// setup with the window's waker; background results wake it. Returns events to feed back.
    pub fn start(&mut self, source: Source, waker: &Waker) -> Vec<GalleryEvent> {
        let mut events = Vec::new();
        let wake: Arc<dyn Fn() + Send + Sync> = waker.clone();
        match &self.pool {
            Some(pool) => pool.set_wake(wake.clone()),
            None => match DecodePool::new(DECODE_WORKERS, DECODE_QUEUE, wake.clone()) {
                Ok(pool) => self.pool = Some(pool),
                Err(e) => events.push(failure("decode", e)),
            },
        }
        if source == Source::Engine && matches!(self.engine, EngineState::Off) {
            match Config::standard().and_then(|config| Engine::start(config, wake)) {
                Ok(engine) => self.engine = EngineState::Running(engine),
                Err(e) => {
                    self.engine = EngineState::Unavailable;
                    events.push(failure("engine", e));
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
        if let Some(pool) = &self.pool {
            out.extend(pool.drain().into_iter().map(GalleryEvent::Decoded));
        }
        out
    }

    /// Decode jobs queued or running.
    pub fn decoding(&self) -> usize {
        self.pool.as_ref().map_or(0, DecodePool::busy)
    }

    /// Runs `effects`. Returns whether the view must run again, and events for work that could
    /// not be queued.
    pub fn run(&mut self, effects: Vec<GalleryEffect>, mut tx: Option<&mut Tx>) -> (bool, Vec<GalleryEvent>) {
        let mut rebuild = false;
        let mut events = Vec::new();
        for effect in effects {
            match effect {
                GalleryEffect::LoadTimeline { offset } => {
                    if let Err(e) = self.send(Command::LoadTimeline { limit: PAGE, offset }) {
                        events.push(failure("timeline", e));
                    }
                }
                GalleryEffect::Sync => {
                    if let Err(e) = self.send(Command::Sync) {
                        events.push(failure("sync", e));
                    }
                }
                GalleryEffect::RequestThumbnails { ids, generation } => {
                    let command = Command::RequestThumbnails {
                        ids: ids.clone(),
                        priority: 1,
                        generation,
                    };
                    if self.send(command).is_err() {
                        events.push(GalleryEvent::Rejected { ids, generation });
                    }
                }
                GalleryEffect::CancelThumbnails { generation } => {
                    // A full queue only delays cancellation: the next request carries the
                    // generation, and the engine drops older results on drain regardless.
                    let _ = self.send(Command::CancelThumbnails { generation });
                }
                GalleryEffect::Decode(job) => {
                    let (id, generation) = (job.id, job.generation);
                    let queued = self.pool.as_ref().is_some_and(|pool| pool.submit(job).is_ok());
                    if !queued {
                        events.push(GalleryEvent::Rejected {
                            ids: vec![id],
                            generation,
                        });
                    }
                }
                GalleryEffect::DecodeGeneration(generation) => {
                    if let Some(pool) = &self.pool {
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

fn failure(operation: &'static str, error: impl std::fmt::Display) -> GalleryEvent {
    GalleryEvent::Engine(ente_sync::Event::Error {
        operation,
        message: error.to_string(),
    })
}
