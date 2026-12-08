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
    let mut counter = 1u64;
    assert_eq!(
        step(&mut state, &mut counter, 0.0, SourceEvent::Current(Some(7))),
        [SourceEffect::Close, SourceEffect::Fetch { file: 7, attempt: 1 }]
    );
    assert_eq!(
        step(&mut state, &mut counter, 0.0, ready(7, 1)),
        [SourceEffect::Show("/cache/7".into())]
    );
    assert_eq!(state.phase(), SourcePhase::Showing { file: 7, attempt: 1 });
    // The same current file again (any rebuild) neither refetches nor reshows.
    assert!(step(&mut state, &mut counter, 0.0, SourceEvent::Current(Some(7))).is_empty());
    assert!(step(&mut state, &mut counter, 0.0, ready(7, 1)).is_empty());
}

#[test]
fn a_late_answer_for_a_file_the_viewer_left_changes_nothing() {
    let mut state = SourceState::new();
    let mut counter = 1u64;
    step(&mut state, &mut counter, 0.0, SourceEvent::Current(Some(7)));
    assert_eq!(
        step(&mut state, &mut counter, 0.0, SourceEvent::Current(Some(8))),
        [SourceEffect::Close, SourceEffect::Fetch { file: 8, attempt: 2 }]
    );
    assert!(step(&mut state, &mut counter, 0.0, ready(7, 1)).is_empty());
    assert_eq!(
        state.phase(),
        SourcePhase::Fetching {
            file: 8,
            attempt: 2,
            retries: 0
        }
    );
    assert_eq!(
        step(&mut state, &mut counter, 0.0, ready(8, 2)),
        [SourceEffect::Show("/cache/8".into())]
    );
}

#[test]
fn refetching_the_same_file_ignores_the_superseded_attempt() {
    let mut state = SourceState::new();
    let mut counter = 1u64;
    step(&mut state, &mut counter, 0.0, SourceEvent::Current(Some(7)));
    step(&mut state, &mut counter, 0.0, SourceEvent::Current(Some(8)));
    let fx = step(&mut state, &mut counter, 0.0, SourceEvent::Current(Some(7)));
    let live = fetch_attempt(&fx);
    assert_eq!(live, 3, "returning to 7 allocates a fresh attempt");
    // The first fetch of 7 answers now that the viewer shows 7 again. Its path
    // may already be gone (a later request releases the cache), so it must not Show.
    assert!(step(&mut state, &mut counter, 0.0, ready(7, 1)).is_empty());
    assert_eq!(
        state.phase(),
        SourcePhase::Fetching {
            file: 7,
            attempt: live,
            retries: 0
        }
    );
    assert_eq!(
        step(&mut state, &mut counter, 0.0, ready(7, live)),
        [SourceEffect::Show("/cache/7".into())]
    );
}

#[test]
fn closing_or_leaving_still_images_closes_the_host_once() {
    let mut state = SourceState::new();
    let mut counter = 1u64;
    assert!(step(&mut state, &mut counter, 0.0, SourceEvent::Current(None)).is_empty());
    step(&mut state, &mut counter, 0.0, SourceEvent::Current(Some(7)));
    step(&mut state, &mut counter, 0.0, ready(7, 1));
    assert_eq!(
        step(&mut state, &mut counter, 0.0, SourceEvent::Current(None)),
        [SourceEffect::Close]
    );
    assert!(step(&mut state, &mut counter, 0.0, SourceEvent::Current(None)).is_empty());
    // An answer arriving after close starts nothing.
    assert!(step(&mut state, &mut counter, 0.0, ready(7, 1)).is_empty());
    assert_eq!(state.phase(), SourcePhase::Idle);
}

#[test]
fn a_refused_fetch_backs_off_then_fails_retryably() {
    let mut state = SourceState::new();
    let mut counter = 1u64;
    let fx = step(&mut state, &mut counter, 0.0, SourceEvent::Current(Some(7)));
    let mut attempt = fetch_attempt(&fx);
    let mut now = 0.0;
    // Literal backoff schedule: 0.5 s, then 1 s, then 2 s (three retries before the cap).
    for (index, delay) in [0.5, 1.0, 2.0].into_iter().enumerate() {
        let retry = index as u8 + 1;
        let fx = step(&mut state, &mut counter, now, SourceEvent::Refused { file: 7, attempt });
        assert_eq!(
            fx,
            [SourceEffect::WakeAt {
                deadline: now + delay,
                attempt,
            }],
            "refusal {retry} must wait for its backoff timer"
        );
        // A stale wake token changes nothing while the timer is pending.
        assert!(
            step(
                &mut state,
                &mut counter,
                now,
                SourceEvent::Wake { attempt: attempt + 99 }
            )
            .is_empty()
        );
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
        let fx = step(&mut state, &mut counter, now, SourceEvent::Wake { attempt });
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
    let fx = step(&mut state, &mut counter, now, SourceEvent::Refused { file: 7, attempt });
    assert_eq!(
        fx,
        [
            SourceEffect::Close,
            SourceEffect::Failed {
                file: 7,
                retryable: true
            }
        ],
        "the last refused attempt reports a retryable failure"
    );
    assert_eq!(
        state.phase(),
        SourcePhase::Failed {
            file: 7,
            retryable: true
        }
    );
    // Late answers and stale timer tokens cannot revive the failed file.
    assert!(step(&mut state, &mut counter, now, ready(7, attempt)).is_empty());
    assert!(step(&mut state, &mut counter, now, SourceEvent::Wake { attempt }).is_empty());
    assert!(step(&mut state, &mut counter, now, SourceEvent::Current(Some(7))).is_empty());
    // Retry starts a fresh bounded sequence.
    let fx = step(&mut state, &mut counter, now, SourceEvent::Retry { file: 7 });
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
fn a_retryable_download_failure_backs_off_then_fails_retryably() {
    let mut state = SourceState::new();
    let mut counter = 1u64;
    let fx = step(&mut state, &mut counter, 0.0, SourceEvent::Current(Some(7)));
    let mut attempt = fetch_attempt(&fx);
    let mut now = 0.0;
    // The same bounded schedule as a refusal: 0.5 s, 1 s, 2 s, then the terminal failure.
    for (index, delay) in [0.5, 1.0, 2.0].into_iter().enumerate() {
        let retry = index as u8 + 1;
        let fx = step(
            &mut state,
            &mut counter,
            now,
            SourceEvent::Failed {
                file: 7,
                attempt,
                retryable: true,
            },
        );
        assert_eq!(
            fx,
            [SourceEffect::WakeAt {
                deadline: now + delay,
                attempt,
            }],
            "failure {retry} must wait for its backoff timer"
        );
        let SourcePhase::Retrying { due, .. } = state.phase() else {
            panic!("a pending retry");
        };
        now = due;
        attempt = fetch_attempt(&step(&mut state, &mut counter, now, SourceEvent::Wake { attempt }));
    }
    let fx = step(
        &mut state,
        &mut counter,
        now,
        SourceEvent::Failed {
            file: 7,
            attempt,
            retryable: true,
        },
    );
    assert_eq!(
        fx,
        [
            SourceEffect::Close,
            SourceEffect::Failed {
                file: 7,
                retryable: true
            }
        ],
        "the last failed attempt reports a retryable failure"
    );
    assert_eq!(
        state.phase(),
        SourcePhase::Failed {
            file: 7,
            retryable: true
        }
    );
    // Retry starts a fresh bounded sequence.
    let fx = step(&mut state, &mut counter, now, SourceEvent::Retry { file: 7 });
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
fn a_non_retryable_download_failure_is_terminal_at_once() {
    let mut state = SourceState::new();
    let mut counter = 1u64;
    let fx = step(&mut state, &mut counter, 0.0, SourceEvent::Current(Some(7)));
    let attempt = fetch_attempt(&fx);
    let fx = step(
        &mut state,
        &mut counter,
        0.0,
        SourceEvent::Failed {
            file: 7,
            attempt,
            retryable: false,
        },
    );
    assert_eq!(
        fx,
        [
            SourceEffect::Close,
            SourceEffect::Failed {
                file: 7,
                retryable: false
            }
        ],
        "corrupt or undecryptable bytes must not retry"
    );
    assert_eq!(
        state.phase(),
        SourcePhase::Failed {
            file: 7,
            retryable: false
        }
    );
    // Late answers cannot revive it, and the next file still starts a fresh fetch.
    assert!(step(&mut state, &mut counter, 0.0, ready(7, attempt)).is_empty());
    let fx = step(&mut state, &mut counter, 0.0, SourceEvent::Current(Some(8)));
    assert_eq!(fetch_attempt(&fx), attempt + 1);
}

#[test]
fn a_failure_for_a_non_live_attempt_or_file_changes_nothing() {
    let mut state = SourceState::new();
    let mut counter = 1u64;
    let fx = step(&mut state, &mut counter, 0.0, SourceEvent::Current(Some(7)));
    let attempt = fetch_attempt(&fx);
    let before = state.phase();
    for event in [
        SourceEvent::Failed {
            file: 7,
            attempt: attempt + 99,
            retryable: true,
        },
        SourceEvent::Failed {
            file: 8,
            attempt,
            retryable: true,
        },
    ] {
        assert!(step(&mut state, &mut counter, 0.0, event).is_empty());
        assert_eq!(state.phase(), before);
    }
}

#[test]
fn moving_away_cancels_the_backoff_timer() {
    let mut state = SourceState::new();
    let mut counter = 1u64;
    let fx = step(&mut state, &mut counter, 0.0, SourceEvent::Current(Some(7)));
    let first = fetch_attempt(&fx);
    let fx = step(
        &mut state,
        &mut counter,
        0.0,
        SourceEvent::Refused {
            file: 7,
            attempt: first,
        },
    );
    assert!(matches!(fx[..], [SourceEffect::WakeAt { .. }]));
    assert_eq!(
        step(&mut state, &mut counter, 0.0, SourceEvent::Current(Some(8))),
        [
            SourceEffect::CancelWake { attempt: first },
            SourceEffect::Close,
            SourceEffect::Fetch { file: 8, attempt: 2 },
        ]
    );
}

#[test]
fn arriving_on_a_fetching_neighbour_adopts_its_fetch() {
    let mut state = SourceState::new();
    let mut counter = 1u64;
    step(&mut state, &mut counter, 0.0, SourceEvent::Current(Some(7)));
    step(&mut state, &mut counter, 0.0, ready(7, 1));
    // The neighbour's prefetch (attempt 9, minted by the slots from the same
    // counter) is already running: adoption enters Fetching under it without
    // emitting a Fetch the host would send over the running download.
    let fx = step(
        &mut state,
        &mut counter,
        0.0,
        SourceEvent::AdoptFetch { file: 8, attempt: 9 },
    );
    assert_eq!(fx, [SourceEffect::Close]);
    assert_eq!(
        state.phase(),
        SourcePhase::Fetching {
            file: 8,
            attempt: 9,
            retries: 0
        }
    );
    // The prefetch's own answer now shows the photo; the previous photo's
    // late answer cannot.
    assert!(step(&mut state, &mut counter, 0.0, ready(7, 1)).is_empty());
    assert_eq!(
        step(&mut state, &mut counter, 0.0, ready(8, 9)),
        [SourceEffect::Show("/cache/8".into())]
    );
    // Adopting the file already showing is a no-op.
    assert!(
        step(
            &mut state,
            &mut counter,
            0.0,
            SourceEvent::AdoptFetch { file: 8, attempt: 9 }
        )
        .is_empty()
    );
}

#[test]
fn arriving_on_a_decoding_neighbour_adopts_its_delivery() {
    let mut state = SourceState::new();
    let mut counter = 1u64;
    step(&mut state, &mut counter, 0.0, SourceEvent::Current(Some(7)));
    // The neighbour fetched already (decode attempt 5): adoption shows the
    // held bytes at once, with no fetch.
    let fx = step(
        &mut state,
        &mut counter,
        0.0,
        SourceEvent::AdoptDelivered {
            file: 8,
            attempt: 5,
            path: "/cache/8".into(),
        },
    );
    assert_eq!(fx, [SourceEffect::Show("/cache/8".into())]);
    assert_eq!(state.phase(), SourcePhase::Showing { file: 8, attempt: 5 });
    assert_eq!(state.delivered(8), Some("/cache/8".into()));
    // From a fetching phase the same adoption replaces the live fetch.
    let mut state = SourceState::new();
    let mut counter = 1u64;
    step(&mut state, &mut counter, 0.0, SourceEvent::Current(Some(7)));
    let fx = step(
        &mut state,
        &mut counter,
        0.0,
        SourceEvent::AdoptDelivered {
            file: 8,
            attempt: 5,
            path: "/cache/8".into(),
        },
    );
    assert_eq!(fx, [SourceEffect::Show("/cache/8".into())]);
    assert_eq!(state.phase(), SourcePhase::Showing { file: 8, attempt: 5 });
}

#[test]
fn adoption_from_retrying_cancels_the_backoff_timer() {
    let mut state = SourceState::new();
    let mut counter = 1u64;
    step(&mut state, &mut counter, 0.0, SourceEvent::Current(Some(7)));
    step(
        &mut state,
        &mut counter,
        0.0,
        SourceEvent::Refused { file: 7, attempt: 1 },
    );
    assert_eq!(
        step(
            &mut state,
            &mut counter,
            0.0,
            SourceEvent::AdoptFetch { file: 8, attempt: 9 }
        ),
        [SourceEffect::CancelWake { attempt: 1 }]
    );
    assert_eq!(
        state.phase(),
        SourcePhase::Fetching {
            file: 8,
            attempt: 9,
            retries: 0
        }
    );
}
