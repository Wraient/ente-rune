use super::*;

fn active(stage: Stage) -> UploadState {
    UploadState::Running {
        attempt: Attempt(7),
        stage,
        progress: StageProgress::Unknown,
    }
}
const STAGES: [Stage; 10] = [
    Stage::Read,
    Stage::Hash,
    Stage::Dedupe,
    Stage::Metadata,
    Stage::Thumbnail,
    Stage::Encrypt,
    Stage::UploadUrls,
    Stage::Put,
    Stage::Finalize,
    Stage::LinkExisting { file_id: 9 },
];
#[test]
fn fresh_job_traverses_all_stages_but_finishes_only_on_created() {
    let mut s = UploadState::default();
    assert_eq!(
        step(&mut s, UploadEvent::Start),
        vec![UploadEffect::Run {
            attempt: Attempt(1),
            stage: Stage::Read
        }]
    );
    for stage in &STAGES[..8] {
        let effects = step(
            &mut s,
            UploadEvent::Succeeded {
                attempt: Attempt(1),
                stage: *stage,
            },
        );
        assert!(matches!(
            effects.as_slice(),
            [UploadEffect::Run {
                attempt: Attempt(1),
                ..
            }]
        ));
    }
    assert!(matches!(
        s,
        UploadState::Running {
            stage: Stage::Finalize,
            ..
        }
    ));
    assert!(
        step(
            &mut s,
            UploadEvent::Succeeded {
                attempt: Attempt(1),
                stage: Stage::Finalize
            }
        )
        .is_empty()
    );
    assert_eq!(
        step(
            &mut s,
            UploadEvent::Created {
                attempt: Attempt(1),
                file_id: 81
            }
        ),
        vec![
            UploadEffect::Discard { attempt: Attempt(1) },
            UploadEffect::Finished(Outcome::Uploaded(81))
        ]
    );
    assert_eq!(s, UploadState::Complete(Outcome::Uploaded(81)));
}
#[test]
fn dedupe_skips_upload_and_links_only_when_needed() {
    let mut same = active(Stage::Dedupe);
    assert_eq!(
        step(
            &mut same,
            UploadEvent::Duplicate {
                attempt: Attempt(7),
                found: Duplicate::InCollection(42)
            }
        ),
        vec![
            UploadEffect::Discard { attempt: Attempt(7) },
            UploadEffect::Finished(Outcome::AlreadyPresent(42))
        ]
    );
    let mut other = active(Stage::Dedupe);
    assert_eq!(
        step(
            &mut other,
            UploadEvent::Duplicate {
                attempt: Attempt(7),
                found: Duplicate::OtherCollection(42)
            }
        ),
        vec![UploadEffect::Run {
            attempt: Attempt(7),
            stage: Stage::LinkExisting { file_id: 42 }
        }]
    );
    step(
        &mut other,
        UploadEvent::Succeeded {
            attempt: Attempt(7),
            stage: Stage::LinkExisting { file_id: 42 },
        },
    );
    assert_eq!(other, UploadState::Complete(Outcome::AddedToCollection(42)));
}
#[test]
fn every_stage_failure_waits_for_explicit_retry_with_a_fresh_attempt() {
    for stage in STAGES {
        let mut s = active(stage);
        assert!(
            step(
                &mut s,
                UploadEvent::Failed {
                    attempt: Attempt(7),
                    stage,
                    reason: Failure::Transient
                }
            )
            .is_empty()
        );
        assert_eq!(
            s,
            UploadState::Failed {
                attempt: Attempt(7),
                stage,
                reason: Failure::Transient
            }
        );
        for _ in 0..1000 {
            assert!(step(&mut s, UploadEvent::Start).is_empty());
        }
        assert_eq!(
            step(&mut s, UploadEvent::Retry),
            vec![UploadEffect::Restart {
                previous: Attempt(7),
                attempt: Attempt(8),
                stage
            }]
        );
        assert!(
            matches!(s, UploadState::Running { attempt: Attempt(8), stage:s, progress:StageProgress::Unknown } if s==stage)
        );
        let before = s;
        for event in [
            UploadEvent::Succeeded {
                attempt: Attempt(7),
                stage,
            },
            UploadEvent::Failed {
                attempt: Attempt(7),
                stage,
                reason: Failure::Io,
            },
            UploadEvent::Created {
                attempt: Attempt(7),
                file_id: 1,
            },
            UploadEvent::Progress {
                attempt: Attempt(7),
                stage,
                done: 1,
                total: 1,
            },
        ] {
            assert!(step(&mut s, event).is_empty());
            assert_eq!(s, before);
        }
    }
}
#[test]
fn old_stage_and_early_create_or_duplicate_answers_change_nothing() {
    let mut s = active(Stage::Thumbnail);
    let before = s;
    for event in [
        UploadEvent::Succeeded {
            attempt: Attempt(7),
            stage: Stage::Metadata,
        },
        UploadEvent::Failed {
            attempt: Attempt(7),
            stage: Stage::Read,
            reason: Failure::Io,
        },
        UploadEvent::Duplicate {
            attempt: Attempt(7),
            found: Duplicate::InCollection(42),
        },
    ] {
        assert!(step(&mut s, event).is_empty());
        assert_eq!(s, before);
    }
    for stage in STAGES.into_iter().filter(|stage| *stage != Stage::Finalize) {
        for mut s in [
            active(stage),
            UploadState::Cancelling {
                attempt: Attempt(7),
                stage,
            },
        ] {
            let before = s;
            assert!(
                step(
                    &mut s,
                    UploadEvent::Created {
                        attempt: Attempt(7),
                        file_id: 42
                    }
                )
                .is_empty(),
                "early create during {before:?}"
            );
            assert_eq!(s, before);
        }
    }
}
#[test]
fn cancel_waits_for_matching_worker_exit_and_never_restarts_itself() {
    for stage in STAGES {
        let mut s = active(stage);
        assert_eq!(
            step(&mut s, UploadEvent::Cancel),
            vec![UploadEffect::Abort {
                attempt: Attempt(7),
                stage
            }]
        );
        let waiting = s;
        for _ in 0..1000 {
            for event in [
                UploadEvent::Cancel,
                UploadEvent::Retry,
                UploadEvent::Stopped { attempt: Attempt(6) },
            ] {
                assert!(step(&mut s, event).is_empty());
                assert_eq!(s, waiting);
            }
        }
        if !matches!(stage, Stage::Finalize | Stage::LinkExisting { .. }) {
            assert!(
                step(
                    &mut s,
                    UploadEvent::Failed {
                        attempt: Attempt(7),
                        stage,
                        reason: Failure::Io
                    }
                )
                .is_empty()
            );
            assert_eq!(s, waiting);
        }
        assert_eq!(
            step(&mut s, UploadEvent::Stopped { attempt: Attempt(7) }),
            vec![UploadEffect::Discard { attempt: Attempt(7) }]
        );
        assert_eq!(s, UploadState::Cancelled);
    }
}
#[test]
fn cancel_racing_a_committed_create_or_collection_link_reports_the_commit() {
    let mut s = active(Stage::Finalize);
    step(&mut s, UploadEvent::Cancel);
    assert_eq!(
        step(
            &mut s,
            UploadEvent::Created {
                attempt: Attempt(7),
                file_id: 33
            }
        )
        .last(),
        Some(&UploadEffect::Finished(Outcome::Uploaded(33)))
    );
    let mut s = active(Stage::LinkExisting { file_id: 44 });
    step(&mut s, UploadEvent::Cancel);
    step(
        &mut s,
        UploadEvent::Succeeded {
            attempt: Attempt(7),
            stage: Stage::LinkExisting { file_id: 44 },
        },
    );
    assert_eq!(s, UploadState::Complete(Outcome::AddedToCollection(44)));
    let mut s = active(Stage::Read);
    step(&mut s, UploadEvent::Cancel);
    let before = s;
    assert!(
        step(
            &mut s,
            UploadEvent::Created {
                attempt: Attempt(7),
                file_id: 33
            }
        )
        .is_empty()
    );
    assert_eq!(s, before);
}
#[test]
fn progress_is_tagged_monotonic_bounded_and_coalesced() {
    let mut s = active(Stage::Put);
    let p = |a, stage, done, total| UploadEvent::Progress {
        attempt: Attempt(a),
        stage,
        done,
        total,
    };
    assert_eq!(
        step(&mut s, p(7, Stage::Put, 10, 20)),
        vec![UploadEffect::Progress {
            stage: Stage::Put,
            done: 10,
            total: 20
        }]
    );
    let before = s;
    for event in [
        p(7, Stage::Put, 10, 20),
        p(7, Stage::Put, 9, 20),
        p(7, Stage::Put, 21, 20),
        p(7, Stage::Put, 11, 21),
        p(6, Stage::Put, 11, 20),
        p(7, Stage::Encrypt, 11, 20),
    ] {
        assert!(step(&mut s, event).is_empty());
        assert_eq!(s, before);
    }
    assert_eq!(step(&mut s, p(7, Stage::Put, 20, 20)).len(), 1);
}
#[test]
fn exhausted_attempt_never_wraps_and_all_terminal_events_go_quiet() {
    let mut s = UploadState::Failed {
        attempt: Attempt(u64::MAX),
        stage: Stage::Encrypt,
        reason: Failure::Io,
    };
    assert_eq!(
        step(&mut s, UploadEvent::Retry),
        vec![UploadEffect::Discard {
            attempt: Attempt(u64::MAX)
        }]
    );
    assert_eq!(s, UploadState::Exhausted);
    for mut state in [s, UploadState::Cancelled, UploadState::Complete(Outcome::Uploaded(1))] {
        let before = state;
        for _ in 0..1000 {
            for event in [
                UploadEvent::Start,
                UploadEvent::Cancel,
                UploadEvent::Retry,
                UploadEvent::Stopped { attempt: Attempt(7) },
                UploadEvent::Succeeded {
                    attempt: Attempt(7),
                    stage: Stage::Finalize,
                },
                UploadEvent::Created {
                    attempt: Attempt(7),
                    file_id: 42,
                },
                UploadEvent::Duplicate {
                    attempt: Attempt(7),
                    found: Duplicate::InCollection(42),
                },
                UploadEvent::Failed {
                    attempt: Attempt(7),
                    stage: Stage::Read,
                    reason: Failure::Io,
                },
                UploadEvent::Progress {
                    attempt: Attempt(7),
                    stage: Stage::Put,
                    done: 1,
                    total: 1,
                },
            ] {
                assert!(step(&mut state, event).is_empty());
                assert_eq!(state, before);
            }
        }
    }
}
#[test]
fn queued_and_failed_cancel_have_no_live_worker_to_wait_for() {
    let mut s = UploadState::Queued;
    assert!(step(&mut s, UploadEvent::Cancel).is_empty());
    assert_eq!(s, UploadState::Cancelled);
    let mut s = UploadState::Failed {
        attempt: Attempt(2),
        stage: Stage::Put,
        reason: Failure::Quota,
    };
    assert_eq!(
        step(&mut s, UploadEvent::Cancel),
        vec![UploadEffect::Discard { attempt: Attempt(2) }]
    );
    assert_eq!(s, UploadState::Cancelled);
}
#[test]
#[ignore = "slice 2: real HTTP runner, multipart completion and ambiguous create reconciliation"]
fn network_retry_resumes_ciphertext_parts_without_nonce_or_key_reuse() {
    panic!("slice 2 not implemented");
}
#[test]
#[ignore = "slice 3: EXIF, bounded image thumbnail adapter and source-stability check"]
fn metadata_and_thumbnail_match_electron_fixtures() {
    panic!("slice 3 not implemented");
}
#[test]
#[ignore = "slice 4: durable journal, bounded queue and shutdown/restart resume"]
fn restart_reopens_only_authenticated_upload_artifacts() {
    panic!("slice 4 not implemented");
}
#[test]
#[ignore = "slice 5: live-photo ZIP and ente-video thumbnail adapter"]
fn live_photo_and_video_upload_are_electron_readable() {
    panic!("slice 5 not implemented");
}

#[test]
fn changed_or_missing_source_retry_restarts_from_read_and_invalidates_old_artifacts() {
    for reason in [Failure::SourceChanged, Failure::SourceMissing] {
        let mut s = UploadState::Failed {
            attempt: Attempt(7),
            stage: Stage::Put,
            reason,
        };
        assert_eq!(
            step(&mut s, UploadEvent::Retry),
            vec![UploadEffect::Restart {
                previous: Attempt(7),
                attempt: Attempt(8),
                stage: Stage::Read,
            }]
        );
    }
}

#[test]
fn failed_committing_cancel_waits_for_reconciliation_and_reports_a_known_commit() {
    for stage in [Stage::Finalize, Stage::LinkExisting { file_id: 44 }] {
        let mut s = active(stage);
        step(
            &mut s,
            UploadEvent::Failed {
                attempt: Attempt(7),
                stage,
                reason: Failure::Io,
            },
        );
        let effects = step(&mut s, UploadEvent::Cancel);
        assert_eq!(
            effects,
            vec![UploadEffect::Reconcile {
                attempt: Attempt(7),
                stage
            }]
        );
        assert!(matches!(s, UploadState::Cancelling { attempt: Attempt(7), stage: actual } if actual == stage));
        assert!(
            !effects
                .iter()
                .any(|effect| matches!(effect, UploadEffect::Discard { .. }))
        );
        let (event, outcome) = match stage {
            Stage::Finalize => (
                UploadEvent::Created {
                    attempt: Attempt(7),
                    file_id: 33,
                },
                Outcome::Uploaded(33),
            ),
            Stage::LinkExisting { file_id } => (
                UploadEvent::Succeeded {
                    attempt: Attempt(7),
                    stage,
                },
                Outcome::AddedToCollection(file_id),
            ),
            Stage::Read
            | Stage::Hash
            | Stage::Dedupe
            | Stage::Metadata
            | Stage::Thumbnail
            | Stage::Encrypt
            | Stage::UploadUrls
            | Stage::Put => unreachable!(),
        };
        assert_eq!(step(&mut s, event).last(), Some(&UploadEffect::Finished(outcome)));
        assert_eq!(s, UploadState::Complete(outcome));
    }
}

#[test]
fn commit_reconciliation_failure_retains_artifacts_and_allows_another_cancel_attempt() {
    for stage in [Stage::Finalize, Stage::LinkExisting { file_id: 44 }] {
        let mut s = UploadState::Failed {
            attempt: Attempt(7),
            stage,
            reason: Failure::Io,
        };
        assert_eq!(
            step(&mut s, UploadEvent::Cancel),
            vec![UploadEffect::Reconcile {
                attempt: Attempt(7),
                stage
            }]
        );
        let waiting = s;
        for (attempt, reported_stage) in [(Attempt(6), stage), (Attempt(7), Stage::Read)] {
            assert!(
                step(
                    &mut s,
                    UploadEvent::Failed {
                        attempt,
                        stage: reported_stage,
                        reason: Failure::Transient
                    }
                )
                .is_empty()
            );
            assert_eq!(s, waiting, "stale reconciliation answer must preserve ownership");
        }
        assert!(
            step(
                &mut s,
                UploadEvent::Failed {
                    attempt: Attempt(7),
                    stage,
                    reason: Failure::Transient
                }
            )
            .is_empty()
        );
        assert_eq!(
            s,
            UploadState::Failed {
                attempt: Attempt(7),
                stage,
                reason: Failure::Transient
            }
        );
        assert_eq!(
            step(&mut s, UploadEvent::Cancel),
            vec![UploadEffect::Reconcile {
                attempt: Attempt(7),
                stage
            }]
        );
        assert!(matches!(s, UploadState::Cancelling { .. }));
        assert_eq!(
            step(&mut s, UploadEvent::Stopped { attempt: Attempt(7) }),
            vec![UploadEffect::Discard { attempt: Attempt(7) }]
        );
        assert_eq!(s, UploadState::Cancelled);
    }
}

#[test]
fn round_two_abort_handoff_ignores_original_failure_and_reports_late_commit() {
    for stage in [Stage::Finalize, Stage::LinkExisting { file_id: 44 }] {
        let mut s = active(stage);
        step(&mut s, UploadEvent::Cancel);
        assert!(
            step(
                &mut s,
                UploadEvent::Failed {
                    attempt: Attempt(7),
                    stage,
                    reason: Failure::Io
                }
            )
            .is_empty()
        );
        let (event, outcome) = if stage == Stage::Finalize {
            (
                UploadEvent::Created {
                    attempt: Attempt(7),
                    file_id: 33,
                },
                Outcome::Uploaded(33),
            )
        } else {
            (
                UploadEvent::Succeeded {
                    attempt: Attempt(7),
                    stage,
                },
                Outcome::AddedToCollection(44),
            )
        };
        assert_eq!(
            step(&mut s, event),
            vec![
                UploadEffect::Discard { attempt: Attempt(7) },
                UploadEffect::Finished(outcome)
            ]
        );
        assert_eq!(s, UploadState::Complete(outcome));
    }
}

#[test]
fn round_two_abort_handoff_does_not_start_a_second_settlement_on_cancel() {
    let mut s = active(Stage::Finalize);
    step(&mut s, UploadEvent::Cancel);
    step(
        &mut s,
        UploadEvent::Failed {
            attempt: Attempt(7),
            stage: Stage::Finalize,
            reason: Failure::Io,
        },
    );
    assert!(
        step(&mut s, UploadEvent::Cancel).is_empty(),
        "Abort already owns settlement"
    );
}

#[test]
fn round_two_source_change_retry_reconciles_before_reading_again() {
    for stage in [Stage::Finalize, Stage::LinkExisting { file_id: 44 }] {
        for reason in [Failure::SourceChanged, Failure::SourceMissing] {
            let mut s = UploadState::Failed {
                attempt: Attempt(7),
                stage,
                reason,
            };
            let effects = step(&mut s, UploadEvent::Retry);
            assert!(
                matches!(effects.as_slice(), [UploadEffect::Reconcile { .. }]),
                "{effects:?}"
            );
        }
    }
}

#[test]
fn round_two_read_failure_then_cancel_does_not_clear_commit_obligation() {
    for stage in [Stage::Finalize, Stage::LinkExisting { file_id: 44 }] {
        let mut s = UploadState::Failed {
            attempt: Attempt(7),
            stage,
            reason: Failure::SourceChanged,
        };
        step(&mut s, UploadEvent::Retry);
        step(
            &mut s,
            UploadEvent::Failed {
                attempt: Attempt(8),
                stage: Stage::Read,
                reason: Failure::Io,
            },
        );
        let effects = step(&mut s, UploadEvent::Cancel);
        assert!(
            !effects
                .iter()
                .any(|effect| matches!(effect, UploadEffect::Discard { .. })),
            "commit evidence must survive"
        );
        assert_ne!(s, UploadState::Cancelled);
    }
}
