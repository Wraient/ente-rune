//! Which file the Fit host shows (viewer slice 3c-1). The viewer machine names the current
//! file; this machine fetches its plaintext and hands the path to the Fit host, closing the
//! host when the viewer closes or moves to a file the Fit path cannot draw (videos, live
//! photos; PLAN D8). Fetch answers carry the attempt they answer, so a late answer from an
//! attempt the state no longer waits on changes nothing — including a second fetch of the
//! same file. A refused `ViewerCommand::Fetch` (engine queue full or closed) or an admitted
//! download that later fails retries on a backoff timer bounded by [`MAX_SOURCE_ATTEMPTS`];
//! exhaustion enters [`SourcePhase::Failed`], where the viewer shows the retryable
//! "Couldn't download" state (`download-progress.ts:4-16`) and its Retry button re-requests
//! through `SourceEvent::Retry`. A failure a retry cannot fix (decrypt, corrupt metadata)
//! enters `Failed { retryable: false }` at once, so Retry is not offered for bytes that can
//! never change. The current file fetches through the leased `ViewerCommand::Fetch` lane;
//! the machine remembers the delivered path while it shows the file, so the host can hand
//! the same bytes to the slots for another decode without refetching. Attempts
//! come from the viewer's single ticket counter (lent into [`step`] by the
//! host), so current and neighbour tickets share one strictly increasing
//! space; arriving on a fetching or fetched neighbour adopts that work
//! (`AdoptFetch`/`AdoptDelivered`) instead of restarting the download.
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
    /// Every bounded attempt was refused or failed; `retryable` decides whether the viewer
    /// offers its Retry button.
    Failed { file: i64, retryable: bool },
}

/// The explicit source machine: the phase and the path the accepted fetch
/// delivered. Attempts come from the caller-owned ticket counter [`step`]
/// receives — the same counter the slots mint theirs from — so closing and
/// reopening a file never reuses an attempt a late answer could still match;
/// the path is set only while the phase shows its file.
#[derive(Clone, Debug, PartialEq)]
pub struct SourceState {
    phase: SourcePhase,
    delivered: Option<PathBuf>,
}
#[derive(Debug)]
pub enum SourceEvent {
    /// The viewer's current still image, or `None` when closed or showing another kind.
    Current(Option<i64>),
    /// A fetched file's plaintext path, answering one attempt.
    Ready { file: i64, attempt: u64, path: PathBuf },
    /// The engine refused the request, answering one attempt.
    Refused { file: i64, attempt: u64 },
    /// An admitted download failed, answering one attempt. `retryable` is false for errors
    /// a retry cannot fix (decrypt, corrupt metadata).
    Failed { file: i64, attempt: u64, retryable: bool },
    /// The viewer's Retry button for the failed current file.
    Retry { file: i64 },
    /// A backoff timer became due; `attempt` is the token it was armed with.
    Wake { attempt: u64 },
    /// The viewer arrived on a neighbour whose prefetch fetch is already
    /// running under `attempt`: adopt it instead of allocating a fresh fetch
    /// that would retire the download and lose its progress.
    AdoptFetch { file: i64, attempt: u64 },
    /// The viewer arrived on a neighbour whose fetch already delivered:
    /// adopt the held plaintext path instead of fetching the same bytes
    /// again. `attempt` is the slot's decode attempt, or a fresh ticket for
    /// an already-ready slot.
    AdoptDelivered { file: i64, attempt: u64, path: PathBuf },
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
    /// Every attempt was refused or failed: show the viewer's failure, retryable only when a
    /// fresh request could succeed.
    Failed {
        file: i64,
        retryable: bool,
    },
}

impl SourceState {
    pub const fn new() -> Self {
        Self {
            phase: SourcePhase::Idle,
            delivered: None,
        }
    }

    pub fn phase(&self) -> SourcePhase {
        self.phase
    }

    /// The path the accepted fetch delivered for `file`, if this machine still shows it.
    /// The host re-dispatches it when the slots re-admit the same photo after a retryable
    /// decode failure, instead of downloading the same bytes again.
    pub fn delivered(&self, file: i64) -> Option<PathBuf> {
        match self.phase {
            SourcePhase::Showing { file: showing, .. } if showing == file => self.delivered.clone(),
            _ => None,
        }
    }

    /// The live attempt for `file`, so the host rejects an answer for any other attempt.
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
pub fn step(state: &mut SourceState, counter: &mut u64, now: f64, event: SourceEvent) -> Vec<SourceEffect> {
    let mut fx = Vec::new();
    match (state.phase, event) {
        (SourcePhase::Idle, SourceEvent::Current(None)) => {}
        (SourcePhase::Idle, SourceEvent::Current(Some(file))) => {
            // The old photo leaves the screen now; the new one's thumbnail shows while it loads.
            fx.push(SourceEffect::Close);
            state.phase = fetch(counter, file, 0, &mut fx);
        }
        (SourcePhase::Idle, SourceEvent::AdoptFetch { file, attempt }) => {
            // The Fit host is already closed in Idle; the adopted fetch is
            // running in the engine, so nothing is sent.
            state.phase = fetching(file, attempt);
        }
        (SourcePhase::Idle, SourceEvent::AdoptDelivered { file, attempt, path }) => {
            state.phase = SourcePhase::Showing { file, attempt };
            state.delivered = Some(path.clone());
            fx.push(SourceEffect::Show(path));
        }
        (
            SourcePhase::Idle,
            SourceEvent::Ready { .. }
            | SourceEvent::Refused { .. }
            | SourceEvent::Failed { .. }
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
            state.phase = fetch(counter, next, 0, &mut fx);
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
            state.delivered = Some(path.clone());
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
            // A refusal is always retryable: the engine queue was full or closed.
            state.phase = retry_or_fail(now, file, attempt, retries, true, &mut fx);
        }
        (SourcePhase::Fetching { .. }, SourceEvent::Refused { .. }) => {}
        (
            SourcePhase::Fetching { file, attempt, retries },
            SourceEvent::Failed {
                file: failed,
                attempt: failed_attempt,
                retryable,
            },
        ) if file == failed && attempt == failed_attempt => {
            state.phase = retry_or_fail(now, file, attempt, retries, retryable, &mut fx);
        }
        (SourcePhase::Fetching { .. }, SourceEvent::Failed { .. }) => {}
        (SourcePhase::Fetching { .. }, SourceEvent::Retry { .. } | SourceEvent::Wake { .. }) => {}
        (
            SourcePhase::Fetching { file, attempt, .. },
            SourceEvent::AdoptFetch {
                file: adopted,
                attempt: adopted_attempt,
            },
        ) if file == adopted && attempt == adopted_attempt => {}
        (SourcePhase::Fetching { .. }, SourceEvent::AdoptFetch { file, attempt }) => {
            state.phase = fetching(file, attempt);
        }
        (SourcePhase::Fetching { .. }, SourceEvent::AdoptDelivered { file, attempt, path }) => {
            state.phase = SourcePhase::Showing { file, attempt };
            state.delivered = Some(path.clone());
            fx.push(SourceEffect::Show(path));
        }
        (SourcePhase::Retrying { attempt, .. }, SourceEvent::Current(None)) => {
            state.phase = SourcePhase::Idle;
            fx.push(SourceEffect::CancelWake { attempt });
            fx.push(SourceEffect::Close);
        }
        (SourcePhase::Retrying { file, .. }, SourceEvent::Current(Some(next))) if file == next => {}
        (SourcePhase::Retrying { attempt, .. }, SourceEvent::Current(Some(next))) => {
            fx.push(SourceEffect::CancelWake { attempt });
            fx.push(SourceEffect::Close);
            state.phase = fetch(counter, next, 0, &mut fx);
        }
        (SourcePhase::Retrying { file, attempt, .. }, SourceEvent::Retry { file: retried }) if file == retried => {
            fx.push(SourceEffect::CancelWake { attempt });
            state.phase = fetch(counter, file, 0, &mut fx);
        }
        (
            SourcePhase::Retrying {
                file, attempt, retries, ..
            },
            SourceEvent::Wake { attempt: fired },
        ) if attempt == fired => {
            // The timer is consumed; the retry gets a fresh attempt so an answer to the
            // refused request can never match it.
            state.phase = fetch(counter, file, retries, &mut fx);
        }
        (SourcePhase::Retrying { attempt, .. }, SourceEvent::AdoptFetch { file, attempt: adopted }) => {
            fx.push(SourceEffect::CancelWake { attempt });
            state.phase = fetching(file, adopted);
        }
        (
            SourcePhase::Retrying { attempt, .. },
            SourceEvent::AdoptDelivered {
                file,
                attempt: adopted,
                path,
            },
        ) => {
            fx.push(SourceEffect::CancelWake { attempt });
            state.phase = SourcePhase::Showing { file, attempt: adopted };
            state.delivered = Some(path.clone());
            fx.push(SourceEffect::Show(path));
        }
        (
            SourcePhase::Retrying { .. },
            SourceEvent::Ready { .. }
            | SourceEvent::Refused { .. }
            | SourceEvent::Failed { .. }
            | SourceEvent::Retry { .. }
            | SourceEvent::Wake { .. },
        ) => {}
        (SourcePhase::Showing { .. }, SourceEvent::Current(None)) => {
            state.phase = SourcePhase::Idle;
            state.delivered = None;
            fx.push(SourceEffect::Close);
        }
        (SourcePhase::Showing { file, .. }, SourceEvent::Current(Some(next))) if file == next => {}
        (SourcePhase::Showing { .. }, SourceEvent::Current(Some(next))) => {
            fx.push(SourceEffect::Close);
            state.delivered = None;
            state.phase = fetch(counter, next, 0, &mut fx);
        }
        (SourcePhase::Showing { file, .. }, SourceEvent::AdoptFetch { file: adopted, .. }) if file == adopted => {}
        (SourcePhase::Showing { .. }, SourceEvent::AdoptFetch { file, attempt }) => {
            fx.push(SourceEffect::Close);
            state.delivered = None;
            state.phase = fetching(file, attempt);
        }
        (SourcePhase::Showing { file, .. }, SourceEvent::AdoptDelivered { file: adopted, .. }) if file == adopted => {}
        (SourcePhase::Showing { .. }, SourceEvent::AdoptDelivered { file, attempt, path }) => {
            fx.push(SourceEffect::Close);
            state.phase = SourcePhase::Showing { file, attempt };
            state.delivered = Some(path.clone());
            fx.push(SourceEffect::Show(path));
        }
        (
            SourcePhase::Showing { .. },
            SourceEvent::Ready { .. }
            | SourceEvent::Refused { .. }
            | SourceEvent::Failed { .. }
            | SourceEvent::Retry { .. }
            | SourceEvent::Wake { .. },
        ) => {}
        (SourcePhase::Failed { .. }, SourceEvent::Current(None)) => {
            // Entering Failed already closed the Fit host.
            state.phase = SourcePhase::Idle;
        }
        (SourcePhase::Failed { file, .. }, SourceEvent::Current(Some(next))) if file == next => {}
        (SourcePhase::Failed { .. }, SourceEvent::Current(Some(next))) => {
            // The failed slide left the screen; its Fit host is already closed.
            state.phase = fetch(counter, next, 0, &mut fx);
        }
        (SourcePhase::Failed { file, .. }, SourceEvent::Retry { file: retried }) if file == retried => {
            state.phase = fetch(counter, file, 0, &mut fx);
        }
        (SourcePhase::Failed { .. }, SourceEvent::AdoptFetch { file, attempt }) => {
            // Entering Failed already closed the Fit host.
            state.phase = fetching(file, attempt);
        }
        (SourcePhase::Failed { .. }, SourceEvent::AdoptDelivered { file, attempt, path }) => {
            state.phase = SourcePhase::Showing { file, attempt };
            state.delivered = Some(path.clone());
            fx.push(SourceEffect::Show(path));
        }
        (
            SourcePhase::Failed { .. },
            SourceEvent::Ready { .. }
            | SourceEvent::Refused { .. }
            | SourceEvent::Failed { .. }
            | SourceEvent::Retry { .. }
            | SourceEvent::Wake { .. },
        ) => {}
    }
    fx
}

fn fetching(file: i64, attempt: u64) -> SourcePhase {
    SourcePhase::Fetching {
        file,
        attempt,
        retries: 0,
    }
}

/// One failed attempt either arms the next backoff or reports the terminal failure. A
/// non-retryable failure never retries: the same bytes would fail identically.
fn retry_or_fail(
    now: f64,
    file: i64,
    attempt: u64,
    retries: u8,
    retryable: bool,
    fx: &mut Vec<SourceEffect>,
) -> SourcePhase {
    if !retryable || retries + 1 >= MAX_SOURCE_ATTEMPTS {
        fx.push(SourceEffect::Close);
        fx.push(SourceEffect::Failed { file, retryable });
        SourcePhase::Failed { file, retryable }
    } else {
        let due = now + RETRY_BASE_SECS * f64::from(1u32 << retries);
        fx.push(SourceEffect::WakeAt { deadline: due, attempt });
        SourcePhase::Retrying {
            file,
            attempt,
            retries: retries + 1,
            due,
        }
    }
}

/// Allocates a fresh attempt from the shared ticket counter and enters
/// `Fetching`. The counter is the viewer's one monotonic ticket space
/// (`ViewerState::ticket_counter`), so a fetch minted here is always strictly
/// greater than every fetch or decode ticket minted before it.
fn fetch(counter: &mut u64, file: i64, retries: u8, fx: &mut Vec<SourceEffect>) -> SourcePhase {
    let attempt = *counter;
    *counter += 1;
    fx.push(SourceEffect::Fetch { file, attempt });
    SourcePhase::Fetching { file, attempt, retries }
}

#[cfg(test)]
#[path = "source_tests.rs"]
mod source_tests;
