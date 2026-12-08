//! Which file the Fit host shows (viewer slice 3c-1).
//!
//! The viewer machine names the current file; this machine fetches that one file's plaintext
//! and hands its path to the Fit host, closing the host when the viewer closes or moves to a
//! file the Fit path cannot draw (videos, live photos; PLAN D8). Fetch answers carry the
//! attempt they answer, so a late answer from an attempt the state no longer waits on
//! changes nothing — including a second fetch of the same file.
//!
//! A refused `RequestFullFile` (engine queue full or closed) is retried on a backoff timer,
//! bounded by [`MAX_SOURCE_ATTEMPTS`]; exhaustion enters [`SourcePhase::Failed`], where the
//! viewer shows the retryable "Couldn't download" state (Electron `download-progress.ts:4-16`)
//! and its Retry button re-requests through `SourceEvent::Retry`.
//!
//! Slice 3c-1 fetches the current file only, through the engine's single-file
//! `RequestFullFile` (the gallery-to-viewer journey photoswipe opens on,
//! web/packages/gallery/components/viewer/FileViewer.tsx at ente 82415edd). Neighbour prefetch and
//! the leased, attempt-tagged `ViewerCommand::Fetch` path are slice 3c-2.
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
    /// Arm the source's single backoff timer. A newer `WakeAt` replaces it.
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

    /// The armed backoff timer, for the host's single source wake slot.
    pub fn pending_wake(&self) -> Option<(u64, f64)> {
        match self.phase {
            SourcePhase::Retrying { attempt, due, .. } => Some((attempt, due)),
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
mod tests {
    use super::*;

    fn ready(file: i64, attempt: u64) -> SourceEvent {
        SourceEvent::Ready {
            file,
            attempt,
            path: format!("/cache/{file}").into(),
        }
    }

    fn fetch_attempt(fx: &[SourceEffect]) -> u64 {
        fx.iter()
            .find_map(|effect| match effect {
                SourceEffect::Fetch { attempt, .. } => Some(*attempt),
                _ => None,
            })
            .expect("a fetch effect")
    }

    #[test]
    fn opening_fetches_then_shows_the_current_file() {
        let mut state = SourceState::new();
        assert_eq!(
            step(&mut state, 0.0, SourceEvent::Current(Some(7))),
            [SourceEffect::Close, SourceEffect::Fetch { file: 7, attempt: 1 }]
        );
        assert_eq!(
            step(&mut state, 0.0, ready(7, 1)),
            [SourceEffect::Show("/cache/7".into())]
        );
        assert_eq!(state.phase(), SourcePhase::Showing { file: 7, attempt: 1 });
        // The same current file again (any rebuild) neither refetches nor reshows.
        assert!(step(&mut state, 0.0, SourceEvent::Current(Some(7))).is_empty());
        assert!(step(&mut state, 0.0, ready(7, 1)).is_empty());
    }

    #[test]
    fn a_late_answer_for_a_file_the_viewer_left_changes_nothing() {
        let mut state = SourceState::new();
        step(&mut state, 0.0, SourceEvent::Current(Some(7)));
        assert_eq!(
            step(&mut state, 0.0, SourceEvent::Current(Some(8))),
            [SourceEffect::Close, SourceEffect::Fetch { file: 8, attempt: 2 }]
        );
        assert!(step(&mut state, 0.0, ready(7, 1)).is_empty());
        assert_eq!(
            state.phase(),
            SourcePhase::Fetching {
                file: 8,
                attempt: 2,
                retries: 0
            }
        );
        assert_eq!(
            step(&mut state, 0.0, ready(8, 2)),
            [SourceEffect::Show("/cache/8".into())]
        );
    }

    #[test]
    fn refetching_the_same_file_ignores_the_superseded_attempt() {
        let mut state = SourceState::new();
        step(&mut state, 0.0, SourceEvent::Current(Some(7)));
        step(&mut state, 0.0, SourceEvent::Current(Some(8)));
        let fx = step(&mut state, 0.0, SourceEvent::Current(Some(7)));
        let live = fetch_attempt(&fx);
        assert_eq!(live, 3, "returning to 7 allocates a fresh attempt");
        // The first fetch of 7 answers now that the viewer shows 7 again. Its path
        // may already be gone (a later request releases the cache), so it must not Show.
        assert!(step(&mut state, 0.0, ready(7, 1)).is_empty());
        assert_eq!(
            state.phase(),
            SourcePhase::Fetching {
                file: 7,
                attempt: live,
                retries: 0
            }
        );
        assert_eq!(
            step(&mut state, 0.0, ready(7, live)),
            [SourceEffect::Show("/cache/7".into())]
        );
    }

    #[test]
    fn closing_or_leaving_still_images_closes_the_host_once() {
        let mut state = SourceState::new();
        assert!(step(&mut state, 0.0, SourceEvent::Current(None)).is_empty());
        step(&mut state, 0.0, SourceEvent::Current(Some(7)));
        step(&mut state, 0.0, ready(7, 1));
        assert_eq!(step(&mut state, 0.0, SourceEvent::Current(None)), [SourceEffect::Close]);
        assert!(step(&mut state, 0.0, SourceEvent::Current(None)).is_empty());
        // An answer arriving after close starts nothing.
        assert!(step(&mut state, 0.0, ready(7, 1)).is_empty());
        assert_eq!(state.phase(), SourcePhase::Idle);
    }

    #[test]
    fn a_refused_fetch_backs_off_then_fails_retryably() {
        let mut state = SourceState::new();
        let fx = step(&mut state, 0.0, SourceEvent::Current(Some(7)));
        let mut attempt = fetch_attempt(&fx);
        let mut now = 0.0;
        // Literal backoff schedule: 0.5 s, then 1 s, then 2 s (three retries before the cap).
        for (index, delay) in [0.5, 1.0, 2.0].into_iter().enumerate() {
            let retry = index as u8 + 1;
            let fx = step(&mut state, now, SourceEvent::Refused { file: 7, attempt });
            assert_eq!(
                fx,
                [SourceEffect::WakeAt {
                    deadline: now + delay,
                    attempt,
                }],
                "refusal {retry} must wait for its backoff timer"
            );
            // A stale wake token changes nothing while the timer is pending.
            assert!(step(&mut state, now, SourceEvent::Wake { attempt: attempt + 99 }).is_empty());
            assert_eq!(
                state.phase(),
                SourcePhase::Retrying {
                    file: 7,
                    attempt,
                    retries: retry,
                    due: now + delay,
                }
            );
            now = state.pending_wake().expect("a pending retry").1;
            let fx = step(&mut state, now, SourceEvent::Wake { attempt });
            attempt = fetch_attempt(&fx);
            assert_eq!(
                state.phase(),
                SourcePhase::Fetching {
                    file: 7,
                    attempt,
                    retries: retry
                }
            );
        }
        let fx = step(&mut state, now, SourceEvent::Refused { file: 7, attempt });
        assert_eq!(
            fx,
            [SourceEffect::Close, SourceEffect::Failed { file: 7 }],
            "the last refused attempt reports a retryable failure"
        );
        assert_eq!(state.phase(), SourcePhase::Failed { file: 7 });
        assert!(state.pending_wake().is_none(), "exhaustion leaves no timer armed");
        // Late answers and stale timer tokens cannot revive the failed file.
        assert!(step(&mut state, now, ready(7, attempt)).is_empty());
        assert!(step(&mut state, now, SourceEvent::Wake { attempt }).is_empty());
        assert!(step(&mut state, now, SourceEvent::Current(Some(7))).is_empty());
        // Retry starts a fresh bounded sequence.
        let fx = step(&mut state, now, SourceEvent::Retry { file: 7 });
        assert_eq!(fetch_attempt(&fx), attempt + 1);
        assert_eq!(
            state.phase(),
            SourcePhase::Fetching {
                file: 7,
                attempt: attempt + 1,
                retries: 0
            }
        );
    }

    #[test]
    fn moving_away_cancels_the_backoff_timer() {
        let mut state = SourceState::new();
        let fx = step(&mut state, 0.0, SourceEvent::Current(Some(7)));
        let first = fetch_attempt(&fx);
        let fx = step(
            &mut state,
            0.0,
            SourceEvent::Refused {
                file: 7,
                attempt: first,
            },
        );
        assert!(matches!(fx[..], [SourceEffect::WakeAt { .. }]));
        assert_eq!(
            step(&mut state, 0.0, SourceEvent::Current(Some(8))),
            [
                SourceEffect::CancelWake { attempt: first },
                SourceEffect::Close,
                SourceEffect::Fetch { file: 8, attempt: 2 },
            ]
        );
        assert!(state.pending_wake().is_none());
    }
}
