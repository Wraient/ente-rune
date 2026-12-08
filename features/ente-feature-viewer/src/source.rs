//! Which file the Fit host shows (viewer slice 3c-1). The viewer machine names the current
//! file; this machine fetches its plaintext and hands the path to the Fit host, closing the
//! host when the viewer closes or moves to a file the Fit path cannot draw (videos, live
//! photos; PLAN D8). Fetch answers carry the attempt they answer, so a late answer from an
//! attempt the state no longer waits on changes nothing — including a second fetch of the
//! same file. A refused `RequestFullFile` (engine queue full or closed) retries on a backoff
//! timer bounded by [`MAX_SOURCE_ATTEMPTS`]; exhaustion enters [`SourcePhase::Failed`], where
//! the viewer shows the retryable "Couldn't download" state (`download-progress.ts:4-16`) and
//! its Retry button re-requests through `SourceEvent::Retry`. Slice 3c-1 fetches the current
//! file only; the leased, attempt-tagged `ViewerCommand::Fetch` path is slice 3c-2.
use std::path::PathBuf;

/// Failed requests per file before [`SourcePhase::Failed`]: the first request plus three
/// backoff retries. Manual Retry starts a fresh bounded sequence.
pub const MAX_SOURCE_ATTEMPTS: u8 = 4;

/// First backoff before a refused request is retried; doubles per consumed attempt.
const RETRY_BASE_SECS: f64 = 0.5;

/// The file the Fit host is fed from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SourcePhase {
    /// No viewer, or its current file is not a still image.
    Idle,
    /// The current file's plaintext was requested under `attempt`.
    Fetching { file: i64, attempt: u64, retries: u8 },
    /// A refused request waits for its backoff timer (`attempt` is also the timer token).
    Retrying {
        file: i64,
        attempt: u64,
        retries: u8,
        due: f64,
    },
    /// The Fit host shows this file.
    Showing { file: i64, attempt: u64 },
    /// Every bounded attempt was refused; the viewer shows a retryable failure.
    Failed { file: i64 },
}

/// The explicit source machine: the phase plus the monotonic attempt counter. The counter
/// lives outside any phase, so closing and reopening a file never reuses an attempt a late
/// answer could still match.
#[derive(Clone, Debug, PartialEq)]
pub struct SourceState {
    phase: SourcePhase,
    next_attempt: u64,
}
#[derive(Debug)]
pub enum SourceEvent {
    /// The viewer's current still image, or `None` when closed or showing another kind.
    Current(Option<i64>),
    /// A fetched file's plaintext path, answering one attempt.
    Ready { file: i64, attempt: u64, path: PathBuf },
    /// The engine refused the request, answering one attempt.
    Refused { file: i64, attempt: u64 },
    /// The viewer's Retry button for the failed current file.
    Retry { file: i64 },
    /// A backoff timer became due; `attempt` is the token it was armed with.
    Wake { attempt: u64 },
}
#[derive(Debug, PartialEq)]
pub enum SourceEffect {
    Fetch {
        file: i64,
        attempt: u64,
    },
    Show(PathBuf),
    /// Close the Fit host (its runner settles before any later `Show` starts a new one).
    Close,
    /// Arm the source's single backoff timer; a newer `WakeAt` replaces it.
    WakeAt {
        deadline: f64,
        attempt: u64,
    },
    /// Drop the pending timer with this attempt token (no-op when a newer one is armed).
    CancelWake {
        attempt: u64,
    },
    /// Every attempt was refused: show the viewer's retryable failure.
    Failed {
        file: i64,
    },
}

impl SourceState {
    pub const fn new() -> Self {
        Self {
            phase: SourcePhase::Idle,
            next_attempt: 1,
        }
    }

    pub fn phase(&self) -> SourcePhase {
        self.phase
    }

    /// The live attempt for `file`, so the host can tag the legacy untagged `FullFileReady`.
    pub fn fetch_attempt(&self, file: i64) -> Option<u64> {
        match self.phase {
            SourcePhase::Fetching {
                file: current, attempt, ..
            } if current == file => Some(attempt),
            _ => None,
        }
    }
}
impl Default for SourceState {
    fn default() -> Self {
        Self::new()
    }
}

#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub fn step(state: &mut SourceState, now: f64, event: SourceEvent) -> Vec<SourceEffect> {
    let mut fx = Vec::new();
    match (state.phase, event) {
        (SourcePhase::Idle, SourceEvent::Current(None)) => {}
        (SourcePhase::Idle, SourceEvent::Current(Some(file))) => {
            // The old photo leaves the screen now; the new one's thumbnail shows while it loads.
            fx.push(SourceEffect::Close);
            state.phase = fetch(state, file, 0, &mut fx);
        }
        (
            SourcePhase::Idle,
            SourceEvent::Ready { .. }
            | SourceEvent::Refused { .. }
            | SourceEvent::Retry { .. }
            | SourceEvent::Wake { .. },
        ) => {}
        (SourcePhase::Fetching { .. }, SourceEvent::Current(None)) => {
            state.phase = SourcePhase::Idle;
            fx.push(SourceEffect::Close);
        }
        (SourcePhase::Fetching { file, .. }, SourceEvent::Current(Some(next))) if file == next => {}
        (SourcePhase::Fetching { .. }, SourceEvent::Current(Some(next))) => {
            fx.push(SourceEffect::Close);
            state.phase = fetch(state, next, 0, &mut fx);
        }
        (
            SourcePhase::Fetching { file, attempt, .. },
            SourceEvent::Ready {
                file: answered,
                attempt: answered_attempt,
                path,
            },
        ) if file == answered && attempt == answered_attempt => {
            state.phase = SourcePhase::Showing { file, attempt };
            fx.push(SourceEffect::Show(path));
        }
        (SourcePhase::Fetching { .. }, SourceEvent::Ready { .. }) => {}
        (
            SourcePhase::Fetching { file, attempt, retries },
            SourceEvent::Refused {
                file: refused,
                attempt: refused_attempt,
            },
        ) if file == refused && attempt == refused_attempt => {
            if retries + 1 >= MAX_SOURCE_ATTEMPTS {
                state.phase = SourcePhase::Failed { file };
                fx.push(SourceEffect::Close);
                fx.push(SourceEffect::Failed { file });
            } else {
                let due = now + RETRY_BASE_SECS * f64::from(1u32 << retries);
                state.phase = SourcePhase::Retrying {
                    file,
                    attempt,
                    retries: retries + 1,
                    due,
                };
                fx.push(SourceEffect::WakeAt { deadline: due, attempt });
            }
        }
        (SourcePhase::Fetching { .. }, SourceEvent::Refused { .. }) => {}
        (SourcePhase::Fetching { .. }, SourceEvent::Retry { .. } | SourceEvent::Wake { .. }) => {}
        (SourcePhase::Retrying { attempt, .. }, SourceEvent::Current(None)) => {
            state.phase = SourcePhase::Idle;
            fx.push(SourceEffect::CancelWake { attempt });
            fx.push(SourceEffect::Close);
        }
        (SourcePhase::Retrying { file, .. }, SourceEvent::Current(Some(next))) if file == next => {}
        (SourcePhase::Retrying { attempt, .. }, SourceEvent::Current(Some(next))) => {
            fx.push(SourceEffect::CancelWake { attempt });
            fx.push(SourceEffect::Close);
            state.phase = fetch(state, next, 0, &mut fx);
        }
        (SourcePhase::Retrying { file, attempt, .. }, SourceEvent::Retry { file: retried }) if file == retried => {
            fx.push(SourceEffect::CancelWake { attempt });
            state.phase = fetch(state, file, 0, &mut fx);
        }
        (
            SourcePhase::Retrying {
                file, attempt, retries, ..
            },
            SourceEvent::Wake { attempt: fired },
        ) if attempt == fired => {
            // The timer is consumed; the retry gets a fresh attempt so the refused
            // request's late answers can never match it.
            state.phase = fetch(state, file, retries, &mut fx);
        }
        (
            SourcePhase::Retrying { .. },
            SourceEvent::Ready { .. }
            | SourceEvent::Refused { .. }
            | SourceEvent::Retry { .. }
            | SourceEvent::Wake { .. },
        ) => {}
        (SourcePhase::Showing { .. }, SourceEvent::Current(None)) => {
            state.phase = SourcePhase::Idle;
            fx.push(SourceEffect::Close);
        }
        (SourcePhase::Showing { file, .. }, SourceEvent::Current(Some(next))) if file == next => {}
        (SourcePhase::Showing { .. }, SourceEvent::Current(Some(next))) => {
            fx.push(SourceEffect::Close);
            state.phase = fetch(state, next, 0, &mut fx);
        }
        (
            SourcePhase::Showing { .. },
            SourceEvent::Ready { .. }
            | SourceEvent::Refused { .. }
            | SourceEvent::Retry { .. }
            | SourceEvent::Wake { .. },
        ) => {}
        (SourcePhase::Failed { .. }, SourceEvent::Current(None)) => {
            // Entering Failed already closed the Fit host.
            state.phase = SourcePhase::Idle;
        }
        (SourcePhase::Failed { file }, SourceEvent::Current(Some(next))) if file == next => {}
        (SourcePhase::Failed { .. }, SourceEvent::Current(Some(next))) => {
            // The failed slide left the screen; its Fit host is already closed.
            state.phase = fetch(state, next, 0, &mut fx);
        }
        (SourcePhase::Failed { file }, SourceEvent::Retry { file: retried }) if file == retried => {
            state.phase = fetch(state, file, 0, &mut fx);
        }
        (
            SourcePhase::Failed { .. },
            SourceEvent::Ready { .. }
            | SourceEvent::Refused { .. }
            | SourceEvent::Retry { .. }
            | SourceEvent::Wake { .. },
        ) => {}
    }
    fx
}

/// Allocates a fresh monotonic attempt and enters `Fetching`.
fn fetch(state: &mut SourceState, file: i64, retries: u8, fx: &mut Vec<SourceEffect>) -> SourcePhase {
    let attempt = state.next_attempt;
    state.next_attempt += 1;
    fx.push(SourceEffect::Fetch { file, attempt });
    SourcePhase::Fetching { file, attempt, retries }
}

#[cfg(test)]
#[path = "source_tests.rs"]
mod source_tests;
