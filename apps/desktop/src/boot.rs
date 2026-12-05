//! Engine boot and handle lifetime (`docs/design/auth.md` §2, §7 PR-3).
//!
//! `Starting` waits for Rune's presented-frame boundary (`Tx::read_presented`); the next
//! poll asks [`step`] to launch the engine on a named worker thread (never in a view, input
//! or frame callback on the UI thread). The answer re-enters through
//! `Started`/`StartFailed`, and only a started engine is linked into the gallery. Resume
//! itself is an engine event; its first `AuthChanged` moves `Resuming` to `Ready`, while the
//! auth machine selects the screen.
//!
//! Scenes and headless runs use [`BootState::Fixture`], which never opens a profile.

use ente_sync::{Config, Engine, EngineHandle};
use rune::Waker;
use std::sync::mpsc::{Receiver, TryRecvError};

/// Where the boot worker should open the engine.
#[derive(Clone)]
pub enum EngineConfig {
    /// The production profile (`Config::standard`), resolved on the boot worker.
    Standard,
    /// A test profile (temporary dirs and a loopback endpoint).
    #[cfg(test)]
    Fixed(Config),
    /// A test-only worker that panics before it can answer; pins the wake-on-unwind path.
    #[cfg(test)]
    Panic,
    /// Scenes and headless runs: never open a profile.
    Fixture,
}

impl EngineConfig {
    /// Resolve on the boot worker: `Config::standard` reads the environment and the HOME
    /// directories, so it never runs on the UI thread.
    fn resolve(&self) -> Result<Config, String> {
        match self {
            Self::Standard => Config::standard().map_err(|e| format!("{e:#}")),
            #[cfg(test)]
            Self::Fixed(config) => Ok(config.clone()),
            #[cfg(test)]
            Self::Panic => unreachable!("the panicking test config never reaches resolve"),
            Self::Fixture => Err("fixture mode has no engine".into()),
        }
    }
}

/// Engine boot phase. `SignedOut`/`SignedIn` are not duplicated here: they are explicit
/// `AuthState` variants, and the root screen is derived from that machine.
pub enum BootState {
    /// App constructed; no frame has been presented yet.
    Starting,
    /// Start (or restart) requested; the worker's answer is owed.
    Launching,
    /// Engine running, waiting for the startup resume answer (`AuthChanged`).
    /// Slice-A hook: the settled `Ready` state is what slice B's restart and retry flows
    /// branch on; nothing in slice A reads the distinction.
    Resuming(Engine),
    /// Engine running; startup answered.
    Ready(Engine),
    /// The engine worker reported a fatal error. The dead handle is kept so a restart can
    /// join it before a replacement takes the profile lock. Slice-B hook: slice A has no
    /// restart action and only the tests join it (on drop, the worker is signalled).
    Failed(Engine),
    /// `Engine::start` failed; there is no engine to join.
    Unavailable,
    /// Scene/headless run: no engine and never one.
    Fixture,
}

/// Why the boot worker could not open the engine. `AlreadyRunning` keeps main's distinct
/// "another Ente Photos instance" text; the official desktop focuses the first instance
/// instead (`desktop/src/main.ts:42-46,62-66` @82415edd).
#[derive(Clone, Debug)]
pub enum BootFailure {
    AlreadyRunning,
    Start(String),
}

pub enum BootEvent {
    /// Rune reported a presented frame (`Tx::read_presented`); only `Starting` uses it.
    FrameDrawn,
    /// The boot worker successfully opened the engine.
    Started(Engine),
    /// The boot worker could not open the engine; the text is for logs only.
    StartFailed(BootFailure),
    /// The worker's startup sequence answered (resume succeeded or signed out).
    Resumed,
    /// `Event::Error { operation: Engine }`: the worker exited fatally.
    WorkerLost,
    /// The auth machine asked for a fresh engine after `BootFailed`.
    Restart,
}

pub enum BootEffect {
    /// Spawn the boot worker. `previous` is joined there before a replacement starts; slice A
    /// always passes `None`, and slice B's restart supplies the dead handle.
    StartEngine { previous: Option<Engine> },
    /// Hand the running engine's command/event handle to the gallery.
    LinkGallery(EngineHandle),
}

/// Total transition; every state × event pair is written out, no wildcard arms.
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub fn step(state: &mut BootState, event: BootEvent) -> Vec<BootEffect> {
    use BootEffect::{LinkGallery, StartEngine};
    use BootEvent::{FrameDrawn, Restart, Resumed, StartFailed, Started, WorkerLost};
    use BootState::{Failed, Fixture, Launching, Ready, Resuming, Starting, Unavailable};
    // Engine is not `Default`; the placeholder is unobservable because every arm writes a
    // real next state before `step` returns.
    let current = std::mem::replace(state, Starting);
    let (next, effects) = match current {
        Starting => match event {
            FrameDrawn => (Launching, vec![StartEngine { previous: None }]),
            // A start answer is not owed yet; `drop` only signals the stray engine's worker.
            Started(engine) => {
                drop(engine);
                (Starting, vec![])
            }
            StartFailed(_) | Resumed | WorkerLost | Restart => (Starting, vec![]),
        },
        Launching => match event {
            Started(engine) => {
                let handle = engine.handle();
                (Resuming(engine), vec![LinkGallery(handle)])
            }
            // The failure is logged once by the shell after `step` accepts it (`run_boot`);
            // a logging step would double every startup failure.
            StartFailed(_) => (Unavailable, vec![]),
            FrameDrawn | Resumed | WorkerLost | Restart => (Launching, vec![]),
        },
        Resuming(engine) => match event {
            Resumed => (Ready(engine), vec![]),
            WorkerLost => (Failed(engine), vec![]),
            Started(stray) => {
                drop(stray);
                (Resuming(engine), vec![])
            }
            FrameDrawn | StartFailed(_) | Restart => (Resuming(engine), vec![]),
        },
        Ready(engine) => match event {
            WorkerLost => (Failed(engine), vec![]),
            Started(stray) => {
                drop(stray);
                (Ready(engine), vec![])
            }
            FrameDrawn | StartFailed(_) | Resumed | Restart => (Ready(engine), vec![]),
        },
        Failed(engine) => match event {
            Restart => (Launching, vec![StartEngine { previous: Some(engine) }]),
            Started(stray) => {
                drop(stray);
                (Failed(engine), vec![])
            }
            FrameDrawn | StartFailed(_) | Resumed | WorkerLost => (Failed(engine), vec![]),
        },
        Unavailable => match event {
            Restart => (Launching, vec![StartEngine { previous: None }]),
            Started(stray) => {
                drop(stray);
                (Unavailable, vec![])
            }
            FrameDrawn | StartFailed(_) | Resumed | WorkerLost => (Unavailable, vec![]),
        },
        Fixture => match event {
            Started(stray) => {
                drop(stray);
                (Fixture, vec![])
            }
            FrameDrawn | StartFailed(_) | Resumed | WorkerLost | Restart => (Fixture, vec![]),
        },
    };
    *state = next;
    effects
}

/// A one-shot engine boot worker. Starting joins a previous engine (a dead worker or a
/// deliberate restart) before opening one on the same profile, so the profile lock is free.
#[derive(Default)]
pub enum EngineBoot {
    #[default]
    Idle,
    Waiting(Receiver<Result<Engine, BootFailure>>),
}

impl EngineBoot {
    /// Spawns the worker; `EngineConfig::resolve` and `Engine::start` both run there.
    pub fn start(&mut self, config: EngineConfig, waker: Waker, previous: Option<Engine>) {
        let (sender, receiver) = std::sync::mpsc::channel();
        let thread_waker = waker.clone();
        let failure_waker = thread_waker.clone();
        let spawned = std::thread::Builder::new().name("ente-boot".into()).spawn(move || {
            // Own the sender: dropping it before the wake means a poll woken by a panicking
            // worker sees `Disconnected`, not `Empty`. The guard runs on every exit, so a
            // panic cannot leave the splash waiting for an unrelated event.
            struct WakeOnExit {
                sender: Option<std::sync::mpsc::Sender<Result<Engine, BootFailure>>>,
                waker: Option<Waker>,
            }
            impl Drop for WakeOnExit {
                fn drop(&mut self) {
                    drop(self.sender.take());
                    if let Some(waker) = self.waker.take() {
                        waker();
                    }
                }
            }
            let exit = WakeOnExit {
                sender: Some(sender),
                waker: Some(thread_waker),
            };
            #[cfg(test)]
            if matches!(&config, EngineConfig::Panic) {
                panic!("test boot worker panic");
            }
            let result = match previous {
                // A panicked join means the worker already exited and released its locks.
                Some(engine) => {
                    let _ = engine.shutdown();
                    Ok(())
                }
                None => Ok(()),
            }
            .and_then(|()| config.resolve().map_err(BootFailure::Start))
            .and_then(|config| {
                Engine::start(config, waker).map_err(|e| {
                    if e.downcast_ref::<ente_sync::AlreadyRunning>().is_some() {
                        BootFailure::AlreadyRunning
                    } else {
                        BootFailure::Start(format!("{e:#}"))
                    }
                })
            });
            if let Some(sender) = &exit.sender {
                let _ = sender.send(result);
            }
            // `exit` drops here: sender first, then the wake.
        });
        *self = match spawned {
            Ok(_) => Self::Waiting(receiver),
            Err(e) => {
                let (sender, receiver) = std::sync::mpsc::channel();
                let _ = sender.send(Err(BootFailure::Start(format!("spawn the engine worker: {e}"))));
                // No engine can produce a start event, so wake the shell directly.
                failure_waker();
                Self::Waiting(receiver)
            }
        };
    }

    /// Nonblocking answer poll. A disconnected worker is reported as a failed start.
    pub fn poll(&mut self) -> Option<Result<Engine, BootFailure>> {
        let Self::Waiting(receiver) = self else {
            return None;
        };
        match receiver.try_recv() {
            Ok(result) => {
                *self = Self::Idle;
                Some(result)
            }
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                *self = Self::Idle;
                Some(Err(BootFailure::Start(
                    "the engine boot worker stopped without an answer".into(),
                )))
            }
        }
    }
}
