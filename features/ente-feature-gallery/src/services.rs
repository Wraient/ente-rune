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

/// Builds the decode executor on [`Services::start`]. `Fn` (not `FnOnce`) so a failed
/// start keeps the caller's policy and a retry reuses the same factory.
type MakeExecutor = Box<dyn Fn(Wake) -> std::io::Result<Box<dyn DecodeExecutor>> + Send>;

/// Which decode executor `start` builds. The factory is only replaced by `Started` on
/// success; a failed build leaves `Default`/`Custom` in place so a retry reuses the same
/// factory instead of silently falling back to the default worker pool.
pub enum ExecutorSlot {
    /// Production default: a [`DecodePool`] with [`DECODE_WORKERS`] threads.
    Default,
    /// A caller-installed factory, kept until it builds successfully.
    Custom(MakeExecutor),
    /// A running executor; `start` reuses it instead of building another.
    Started(Box<dyn DecodeExecutor>),
}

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
    executor: ExecutorSlot,
    waker: Option<Waker>,
    /// Tiles painted since start: tools report time to first thumbnails from it.
    pub painted: u64,
}

impl Services {
    pub fn new() -> Self {
        Self {
            engine: EngineState::Off,
            executor: ExecutorSlot::Default,
            waker: None,
            painted: 0,
        }
    }

    /// Overrides the decode executor constructed on [`Self::start`]. Production leaves this unset
    /// and starts [`DecodePool`]; tests inject [`ente_media::ManualDecodePool`]. Panics after a
    /// successful `start`: the running executor's policy can no longer change.
    pub fn set_executor_factory<E, F>(&mut self, make: F)
    where
        E: DecodeExecutor + 'static,
        F: Fn(Wake) -> std::io::Result<E> + Send + 'static,
    {
        if matches!(self.executor, ExecutorSlot::Started(_)) {
            panic!("decode executor factory cannot be installed after start");
        }
        self.executor = ExecutorSlot::Custom(Box::new(move |wake| Ok(Box::new(make(wake)?))));
    }

    /// Starts the decode pool and, for the real library, the engine. Called from the app's
    /// setup with the window's waker; background results wake it. Returns events to feed back.
    /// A failed executor build keeps the slot (`Default`/`Custom`) so a retry reuses the same
    /// factory; only a success moves to `Started`.
    pub fn start(&mut self, source: Source, waker: &Waker) -> Vec<GalleryEvent> {
        let mut events = Vec::new();
        let wake: Wake = waker.clone();
        self.waker = Some(wake.clone());
        // Build without consuming the caller's policy: the borrow ends with the attempt, and
        // only `Ok` replaces the slot below.
        let attempt: Option<std::io::Result<Box<dyn DecodeExecutor>>> = match &self.executor {
            ExecutorSlot::Started(_) => None,
            ExecutorSlot::Default => Some(
                DecodePool::new(DECODE_WORKERS, DECODE_QUEUE, wake.clone())
                    .map(|pool| Box::new(pool) as Box<dyn DecodeExecutor>),
            ),
            ExecutorSlot::Custom(make) => Some(make(wake.clone())),
        };
        let mut pool_ready = attempt.is_none();
        match attempt {
            None => {
                if let ExecutorSlot::Started(pool) = &self.executor {
                    pool.set_wake(wake.clone());
                }
            }
            Some(Ok(pool)) => {
                self.executor = ExecutorSlot::Started(pool);
                pool_ready = true;
                events.push(GalleryEvent::DecoderReady);
            }
            Some(Err(e)) => events.push(GalleryEvent::DecoderUnavailable(e.to_string())),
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
        if let ExecutorSlot::Started(pool) = &self.executor {
            out.extend(pool.drain().into_iter().map(GalleryEvent::Decoded));
            out.extend(pool.take_dropped().into_iter().map(|dropped| GalleryEvent::Dropped {
                id: dropped.id,
                generation: dropped.generation,
                token: dropped.token,
                reason: dropped.reason,
            }));
        }
        out
    }

    /// Decode jobs queued or running.
    pub fn decoding(&self) -> usize {
        match &self.executor {
            ExecutorSlot::Started(pool) => pool.busy(),
            ExecutorSlot::Default | ExecutorSlot::Custom(_) => 0,
        }
    }

    /// Runs queued decode work synchronously when backed by a manual executor; returns how many
    /// jobs ran (always `0` for background pools).
    pub fn drive_decodes(&self) -> usize {
        match &self.executor {
            ExecutorSlot::Started(pool) => pool.drive(),
            ExecutorSlot::Default | ExecutorSlot::Custom(_) => 0,
        }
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
                GalleryEffect::RequestThumbnails { requests, generation } => {
                    let command = Command::RequestThumbnails {
                        requests: requests.clone(),
                        priority: 1,
                        generation,
                    };
                    if self.send(command).is_err() {
                        events.push(GalleryEvent::RequestFailed { requests, generation });
                    }
                }
                GalleryEffect::CancelThumbnails { requests, generation } => {
                    // A full queue only delays cancellation of dropped attempts: their orphaned
                    // answers carry the old token and match no current attempt, so correctness
                    // holds and only the dropped batch's bandwidth is wasted. A re-admitted
                    // tile's new token supersedes the orphan at the engine anyway (issue #18).
                    // Retained tiles are never named here, so their fetches keep running.
                    let _ = self.send(Command::CancelThumbnails { requests, generation });
                }
                GalleryEffect::CancelDecodes { requests } => {
                    if let ExecutorSlot::Started(pool) = &self.executor {
                        let targets: Vec<(i64, u64)> = requests.iter().map(|r| (r.id, r.token)).collect();
                        pool.cancel(&targets);
                        // Cancelled queued jobs and undelivered results are token-scoped
                        // outcomes; deliver them now so a held payload can use the slot.
                        events.extend(pool.take_dropped().into_iter().map(|dropped| GalleryEvent::Dropped {
                            id: dropped.id,
                            generation: dropped.generation,
                            token: dropped.token,
                            reason: dropped.reason,
                        }));
                    }
                }
                GalleryEffect::Decode(job) => {
                    let (id, generation, token) = (job.id, job.generation, job.token);
                    match &self.executor {
                        ExecutorSlot::Started(pool) => match pool.submit(job) {
                            Ok(()) => {}
                            Err(ente_media::SubmitError::TooLarge) => {
                                events.push(GalleryEvent::Decoded(ente_media::Decoded {
                                    id,
                                    generation,
                                    token,
                                    result: Err(ente_media::DecodeError::TooLarge),
                                }));
                            }
                            Err(ente_media::SubmitError::Full) => {
                                events.push(GalleryEvent::DecodeFull {
                                    requests: vec![crate::tile_events::TileToken { id, token }],
                                    generation,
                                });
                            }
                            Err(ente_media::SubmitError::Stale) => {}
                        },
                        ExecutorSlot::Default | ExecutorSlot::Custom(_) => {
                            events.push(GalleryEvent::DecodeRejected {
                                requests: vec![crate::tile_events::TileToken { id, token }],
                                generation,
                            });
                        }
                    }
                }
                GalleryEffect::DecodeGeneration(generation) => {
                    if let ExecutorSlot::Started(pool) = &self.executor {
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
#[path = "services_tests.rs"]
mod tests;
