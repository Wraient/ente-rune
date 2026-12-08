use super::*;

fn obligation(stage: Stage) -> CommitEvidence {
    let stage = match stage {
        Stage::Finalize => CommitStage::Finalize,
        Stage::LinkExisting { file_id } => CommitStage::LinkExisting { file_id },
        Stage::Read
        | Stage::Hash
        | Stage::Dedupe
        | Stage::Metadata
        | Stage::Thumbnail
        | Stage::Encrypt
        | Stage::UploadUrls
        | Stage::Put => unreachable!(),
    };
    CommitEvidence {
        attempt: Attempt(7),
        stage,
    }
}

#[test]
fn failed_committing_cancel_waits_for_reconciliation_and_reports_a_known_commit() {
    for stage in [Stage::Finalize, Stage::LinkExisting { file_id: 44 }] {
        let mut s = UploadState::Failed {
            attempt: Attempt(7),
            stage,
            reason: Failure::Io,
        };
        assert_eq!(
            step(&mut s, UploadEvent::Cancel),
            vec![UploadEffect::Reconcile {
                attempt: Attempt(8),
                evidence: obligation(stage)
            }]
        );
        let id = if stage == Stage::Finalize { 33 } else { 44 };
        let outcome = if stage == Stage::Finalize {
            Outcome::Uploaded(id)
        } else {
            Outcome::AddedToCollection(id)
        };
        assert_eq!(
            step(
                &mut s,
                UploadEvent::Reconciled {
                    attempt: Attempt(8),
                    result: ReconcileResult::Committed { file_id: id }
                }
            ),
            vec![
                UploadEffect::Discard { attempt: Attempt(7) },
                UploadEffect::Finished(outcome)
            ]
        );
        assert_eq!(s, UploadState::Complete(outcome));
    }
}

#[test]
fn commit_reconciliation_failure_retains_artifacts_and_allows_another_cancel_attempt() {
    for stage in [Stage::Finalize, Stage::LinkExisting { file_id: 44 }] {
        let evidence = obligation(stage);
        let mut s = UploadState::Failed {
            attempt: Attempt(7),
            stage,
            reason: Failure::Io,
        };
        assert_eq!(
            step(&mut s, UploadEvent::Cancel),
            vec![UploadEffect::Reconcile {
                attempt: Attempt(8),
                evidence
            }]
        );
        let waiting = s;
        for event in [
            UploadEvent::Reconciled {
                attempt: Attempt(7),
                result: ReconcileResult::Absent,
            },
            UploadEvent::Failed {
                attempt: Attempt(8),
                stage,
                reason: Failure::Transient,
            },
            UploadEvent::Stopped { attempt: Attempt(8) },
            UploadEvent::SettlementFailed {
                attempt: Attempt(7),
                reason: Failure::Io,
            },
        ] {
            assert!(step(&mut s, event).is_empty());
            assert_eq!(s, waiting);
        }
        assert!(
            step(
                &mut s,
                UploadEvent::Reconciled {
                    attempt: Attempt(8),
                    result: ReconcileResult::Failed(Failure::Transient)
                }
            )
            .is_empty()
        );
        assert_eq!(
            s,
            UploadState::Unresolved {
                evidence,
                attempt: Attempt(8),
                intent: ReconcileIntent::Cancel,
                reason: Failure::Transient
            }
        );
        assert_eq!(
            step(&mut s, UploadEvent::Cancel),
            vec![UploadEffect::Reconcile {
                attempt: Attempt(9),
                evidence
            }]
        );
        let waiting = s;
        assert!(
            step(
                &mut s,
                UploadEvent::Reconciled {
                    attempt: Attempt(8),
                    result: ReconcileResult::Absent
                }
            )
            .is_empty()
        );
        assert_eq!(s, waiting);
        assert_eq!(
            step(
                &mut s,
                UploadEvent::Reconciled {
                    attempt: Attempt(9),
                    result: ReconcileResult::Absent
                }
            ),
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
        let evidence = obligation(stage);
        assert_eq!(
            s,
            UploadState::Reconciling {
                evidence,
                attempt: Attempt(8),
                intent: ReconcileIntent::Cancel
            }
        );
        step(
            &mut s,
            UploadEvent::Reconciled {
                attempt: Attempt(8),
                result: ReconcileResult::Failed(Failure::Io),
            },
        );
        assert_eq!(
            step(&mut s, UploadEvent::Cancel),
            vec![UploadEffect::Reconcile {
                attempt: Attempt(9),
                evidence
            }]
        );
    }
}

#[test]
fn abort_settlement_acknowledgement_is_distinct_and_correlated() {
    for stage in [Stage::Read, Stage::Finalize, Stage::LinkExisting { file_id: 44 }] {
        let mut s = active(stage);
        step(&mut s, UploadEvent::Cancel);
        let waiting = s;
        for event in [
            UploadEvent::Failed {
                attempt: Attempt(7),
                stage,
                reason: Failure::Io,
            },
            UploadEvent::Reconciled {
                attempt: Attempt(7),
                result: ReconcileResult::Absent,
            },
            UploadEvent::SettlementFailed {
                attempt: Attempt(6),
                reason: Failure::Io,
            },
        ] {
            assert!(step(&mut s, event).is_empty());
            assert_eq!(s, waiting);
        }
        assert!(
            step(
                &mut s,
                UploadEvent::SettlementFailed {
                    attempt: Attempt(7),
                    reason: Failure::Transient
                }
            )
            .is_empty()
        );
        if stage == Stage::Read {
            assert_eq!(
                s,
                UploadState::Failed {
                    attempt: Attempt(7),
                    stage,
                    reason: Failure::Transient
                }
            );
        } else {
            assert_eq!(
                s,
                UploadState::Unresolved {
                    evidence: obligation(stage),
                    attempt: Attempt(7),
                    intent: ReconcileIntent::Cancel,
                    reason: Failure::Transient
                }
            );
            assert_eq!(
                step(&mut s, UploadEvent::Retry),
                vec![UploadEffect::Reconcile {
                    attempt: Attempt(8),
                    evidence: obligation(stage)
                }]
            );
        }
    }
}

#[test]
fn all_committing_retries_confirm_absence_before_restart_and_reject_stale_queries() {
    for stage in [Stage::Finalize, Stage::LinkExisting { file_id: 44 }] {
        for (reason, next) in [
            (Failure::SourceChanged, Stage::Read),
            (Failure::SourceMissing, Stage::Read),
            (Failure::Io, stage),
            (Failure::Transient, stage),
            (Failure::Authentication, stage),
            (Failure::Quota, stage),
            (Failure::Unsupported, stage),
            (Failure::Panic, stage),
        ] {
            let evidence = obligation(stage);
            let mut s = UploadState::Failed {
                attempt: Attempt(7),
                stage,
                reason,
            };
            assert_eq!(
                step(&mut s, UploadEvent::Retry),
                vec![UploadEffect::Reconcile {
                    attempt: Attempt(8),
                    evidence
                }]
            );
            let waiting = s;
            for event in [
                UploadEvent::Stopped { attempt: Attempt(8) },
                UploadEvent::Created {
                    attempt: Attempt(8),
                    file_id: 33,
                },
                UploadEvent::Failed {
                    attempt: Attempt(8),
                    stage: Stage::Read,
                    reason: Failure::Io,
                },
                UploadEvent::Reconciled {
                    attempt: Attempt(7),
                    result: ReconcileResult::Absent,
                },
            ] {
                assert!(step(&mut s, event).is_empty());
                assert_eq!(s, waiting);
            }
            assert_eq!(
                step(
                    &mut s,
                    UploadEvent::Reconciled {
                        attempt: Attempt(8),
                        result: ReconcileResult::Absent
                    }
                ),
                vec![UploadEffect::Restart {
                    previous: Attempt(7),
                    attempt: Attempt(8),
                    stage: next
                }]
            );
            assert!(matches!(s,UploadState::Running {attempt:Attempt(8),stage:actual,..} if actual==next));
            let restarted = s;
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
            assert_eq!(s, restarted);
            assert!(
                step(
                    &mut s,
                    UploadEvent::Reconciled {
                        attempt: Attempt(8),
                        result: ReconcileResult::Committed { file_id: 33 }
                    }
                )
                .is_empty()
            );
            assert_eq!(s, restarted);
            if next == Stage::Read {
                step(
                    &mut s,
                    UploadEvent::Failed {
                        attempt: Attempt(8),
                        stage: Stage::Read,
                        reason: Failure::Io,
                    },
                );
                assert_eq!(
                    step(&mut s, UploadEvent::Cancel),
                    vec![UploadEffect::Discard { attempt: Attempt(8) }]
                );
                assert_eq!(
                    s,
                    UploadState::Cancelled,
                    "the predecessor was confirmed absent before Read ran"
                );
            }
        }
    }
}

#[test]
fn cancel_during_reconciliation_keeps_the_ticket_and_accepts_original_commit_facts() {
    for stage in [Stage::Finalize, Stage::LinkExisting { file_id: 44 }] {
        let evidence = obligation(stage);
        let mut s = UploadState::Failed {
            attempt: Attempt(7),
            stage,
            reason: Failure::SourceChanged,
        };
        step(&mut s, UploadEvent::Retry);
        assert!(step(&mut s, UploadEvent::Cancel).is_empty());
        assert_eq!(
            s,
            UploadState::Reconciling {
                evidence,
                attempt: Attempt(8),
                intent: ReconcileIntent::Cancel
            }
        );
        let waiting = s;
        assert!(step(&mut s, UploadEvent::Cancel).is_empty());
        assert_eq!(s, waiting);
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
    }
}

#[test]
fn unresolved_reconciliation_keeps_restart_intent_until_cancel_overrides_it() {
    let stage = Stage::Finalize;
    let evidence = obligation(stage);
    let mut s = UploadState::Failed {
        attempt: Attempt(7),
        stage,
        reason: Failure::SourceChanged,
    };
    step(&mut s, UploadEvent::Retry);
    step(
        &mut s,
        UploadEvent::Reconciled {
            attempt: Attempt(8),
            result: ReconcileResult::Failed(Failure::Io),
        },
    );
    assert_eq!(
        s,
        UploadState::Unresolved {
            evidence,
            attempt: Attempt(8),
            intent: ReconcileIntent::RestartSource,
            reason: Failure::Io
        }
    );
    assert_eq!(
        step(&mut s, UploadEvent::Retry),
        vec![UploadEffect::Reconcile {
            attempt: Attempt(9),
            evidence
        }]
    );
    assert_eq!(
        s,
        UploadState::Reconciling {
            evidence,
            attempt: Attempt(9),
            intent: ReconcileIntent::RestartSource
        }
    );
    assert!(step(&mut s, UploadEvent::Cancel).is_empty());
    assert_eq!(
        step(
            &mut s,
            UploadEvent::Reconciled {
                attempt: Attempt(9),
                result: ReconcileResult::Absent
            }
        ),
        vec![UploadEffect::Discard { attempt: Attempt(7) }]
    );
    assert_eq!(s, UploadState::Cancelled);
}

#[test]
fn foreign_link_confirmation_is_recoverable_and_keeps_original_evidence() {
    let stage = Stage::LinkExisting { file_id: 44 };
    let evidence = obligation(stage);
    let mut s = UploadState::Failed {
        attempt: Attempt(7),
        stage,
        reason: Failure::Io,
    };
    step(&mut s, UploadEvent::Cancel);
    assert!(
        step(
            &mut s,
            UploadEvent::Reconciled {
                attempt: Attempt(8),
                result: ReconcileResult::Committed { file_id: 99 }
            }
        )
        .is_empty()
    );
    assert_eq!(
        s,
        UploadState::Unresolved {
            evidence,
            attempt: Attempt(8),
            intent: ReconcileIntent::Cancel,
            reason: Failure::Io
        }
    );
    assert_eq!(
        step(&mut s, UploadEvent::Retry),
        vec![UploadEffect::Reconcile {
            attempt: Attempt(9),
            evidence
        }]
    );
    assert_eq!(
        step(
            &mut s,
            UploadEvent::Reconciled {
                attempt: Attempt(9),
                result: ReconcileResult::Committed { file_id: 44 }
            }
        ),
        vec![
            UploadEffect::Discard { attempt: Attempt(7) },
            UploadEffect::Finished(Outcome::AddedToCollection(44))
        ]
    );
}

#[test]
fn reconcile_query_source_change_restarts_absent_retry_at_read() {
    for stage in [Stage::Finalize, Stage::LinkExisting { file_id: 44 }] {
        for reason in [Failure::SourceChanged, Failure::SourceMissing] {
            let evidence = obligation(stage);
            let mut s = UploadState::Failed {
                attempt: Attempt(7),
                stage,
                reason: Failure::Io,
            };
            assert_eq!(
                step(&mut s, UploadEvent::Retry),
                vec![UploadEffect::Reconcile {
                    attempt: Attempt(8),
                    evidence
                }]
            );
            assert!(
                step(
                    &mut s,
                    UploadEvent::Reconciled {
                        attempt: Attempt(8),
                        result: ReconcileResult::Failed(reason)
                    }
                )
                .is_empty()
            );
            assert_eq!(
                s,
                UploadState::Unresolved {
                    evidence,
                    attempt: Attempt(8),
                    intent: ReconcileIntent::RestartSource,
                    reason
                },
                "query {reason:?} must upgrade Retry to RestartSource for {stage:?}"
            );
            assert_eq!(
                step(&mut s, UploadEvent::Retry),
                vec![UploadEffect::Reconcile {
                    attempt: Attempt(9),
                    evidence
                }]
            );
            assert_eq!(
                step(
                    &mut s,
                    UploadEvent::Reconciled {
                        attempt: Attempt(9),
                        result: ReconcileResult::Absent
                    }
                ),
                vec![UploadEffect::Restart {
                    previous: Attempt(7),
                    attempt: Attempt(9),
                    stage: Stage::Read,
                }],
                "absent after a source change must re-read, never resume {stage:?}"
            );
            assert_eq!(
                s,
                UploadState::Running {
                    attempt: Attempt(9),
                    stage: Stage::Read,
                    progress: StageProgress::Unknown,
                }
            );
        }
    }
}

#[test]
fn settlement_token_exhaustion_retains_evidence_and_accepts_late_commit() {
    let evidence = obligation(Stage::Finalize);
    let mut s = UploadState::Unresolved {
        evidence,
        attempt: Attempt(u64::MAX),
        intent: ReconcileIntent::Cancel,
        reason: Failure::Io,
    };
    assert!(step(&mut s, UploadEvent::Retry).is_empty());
    assert_eq!(s, UploadState::SettlementExhausted(evidence));
    assert!(step(&mut s, UploadEvent::Cancel).is_empty());
    assert_eq!(
        step(
            &mut s,
            UploadEvent::Created {
                attempt: Attempt(7),
                file_id: 33
            }
        ),
        vec![
            UploadEffect::Discard { attempt: Attempt(7) },
            UploadEffect::Finished(Outcome::Uploaded(33))
        ]
    );
}
