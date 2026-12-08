//! Source-machine tests (kept out of source.rs for the file-size cap).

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
        let SourcePhase::Retrying { due, .. } = state.phase() else {
            panic!("a pending retry");
        };
        now = due;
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
}
