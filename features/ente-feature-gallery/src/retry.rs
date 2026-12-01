//! Explicit backoff retry state machine for rejected or overloaded thumbnail requests.

use std::time::Duration;

const RETRY_BASE: Duration = Duration::from_millis(50);
const RETRY_MAX: Duration = Duration::from_secs(2);
pub(crate) const MAX_RETRY_ATTEMPTS: u32 = 8;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RetryState {
    /// No timer needed; `next_attempt` hands out distinct wake ids and `consecutive` tracks
    /// consecutive retries without progress for exponential backoff.
    Idle { next_attempt: u64, consecutive: u32 },
    /// Backoff timer requested; caller arms it once it has a poll clock sample (`Arm`).
    Arming { attempt: u64, consecutive: u32 },
    /// Backoff timer armed until `due` seconds on Rune's frame clock.
    Waiting { attempt: u64, consecutive: u32, due: f64 },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RetryEvent {
    NeedRetry,
    Arm { now: f64 },
    Wake { attempt: u64 },
    Progress,
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetryEffect {
    NeedWake,
    WakeAfter(Duration),
    RetryNow,
    GiveUp,
}

pub fn step(state: &mut RetryState, event: RetryEvent) -> Vec<RetryEffect> {
    match event {
        RetryEvent::NeedRetry => match *state {
            RetryState::Idle {
                next_attempt,
                consecutive,
            } => {
                *state = RetryState::Arming {
                    attempt: next_attempt,
                    consecutive,
                };
                vec![RetryEffect::NeedWake]
            }
            RetryState::Arming { .. } | RetryState::Waiting { .. } => Vec::new(),
        },
        RetryEvent::Arm { now } => match *state {
            RetryState::Arming { attempt, consecutive } => {
                let delay = delay_for(consecutive);
                *state = RetryState::Waiting {
                    attempt,
                    consecutive,
                    due: now + delay.as_secs_f64(),
                };
                vec![RetryEffect::WakeAfter(delay)]
            }
            RetryState::Idle { .. } | RetryState::Waiting { .. } => Vec::new(),
        },
        RetryEvent::Wake { attempt } => match *state {
            RetryState::Waiting {
                attempt: current,
                consecutive,
                ..
            } if attempt == current => {
                if consecutive >= MAX_RETRY_ATTEMPTS {
                    *state = RetryState::Idle {
                        next_attempt: attempt + 1,
                        consecutive: 0,
                    };
                    vec![RetryEffect::GiveUp]
                } else {
                    *state = RetryState::Idle {
                        next_attempt: attempt + 1,
                        consecutive: consecutive + 1,
                    };
                    vec![RetryEffect::RetryNow]
                }
            }
            _ => Vec::new(),
        },
        RetryEvent::Progress => {
            match state {
                RetryState::Idle { consecutive, .. } => *consecutive = 0,
                RetryState::Arming { attempt, .. } | RetryState::Waiting { attempt, .. } => {
                    *state = RetryState::Idle {
                        next_attempt: *attempt + 1,
                        consecutive: 0,
                    };
                }
            }
            Vec::new()
        }
        RetryEvent::Cancel => {
            if let RetryState::Arming { attempt, .. } | RetryState::Waiting { attempt, .. } = *state {
                *state = RetryState::Idle {
                    next_attempt: attempt + 1,
                    consecutive: 0,
                };
            }
            Vec::new()
        }
    }
}

fn delay_for(consecutive: u32) -> Duration {
    let factor = 1u32.checked_shl(consecutive.min(6)).unwrap_or(u32::MAX);
    RETRY_BASE.saturating_mul(factor).min(RETRY_MAX)
}
