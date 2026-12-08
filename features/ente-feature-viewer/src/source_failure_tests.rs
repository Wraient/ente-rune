//! Source-failure transitions (kept out of machine_tests.rs for the file-size cap).

use super::*;

#[test]
fn a_source_failure_shows_retry_and_retry_refetches() {
    let (mut state, _fx) = opened(2, 0);
    // A failure for another slide changes nothing: the status belongs to the current one.
    assert!(
        step(
            &mut state,
            0.0,
            ViewerEvent::SourceFailed {
                file_id: 1,
                retryable: true
            }
        )
        .is_empty()
    );
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::SourceFailed {
            file_id: 0,
            retryable: true,
        },
    );
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::Rebuild)));
    assert_eq!(
        open_state(&state).current_progress(),
        Some(crate::ViewerProgress::Failed {
            message: "the full file could not be downloaded".into(),
            retryable: true,
        })
    );
    // The toolbar Retry resets the failed slot and re-admits the current file; the host
    // turns that FetchFullFile into the source machine's retry.
    let fx = step(&mut state, 0.0, ViewerEvent::Retry);
    assert!(
        fx.iter()
            .any(|e| matches!(e, ViewerEffect::FetchFullFile { file_id: 0, .. }))
    );
    assert!(matches!(slot_state(&state, 0), SlotState::Fetching { .. }));
}

#[test]
fn a_non_retryable_source_failure_is_terminal_and_retry_is_ignored() {
    let (mut state, _fx) = opened(1, 0);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::SourceFailed {
            file_id: 0,
            retryable: false,
        },
    );
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::Rebuild)));
    assert_eq!(
        open_state(&state).current_progress(),
        Some(crate::ViewerProgress::Failed {
            message: "the full file could not be downloaded".into(),
            retryable: false,
        })
    );
    let fx = step(&mut state, 0.0, ViewerEvent::Retry);
    assert!(fx.is_empty(), "corrupt bytes must not offer a retry path");
    match slot_state(&state, 0) {
        SlotState::Failed { disposition, .. } => {
            assert_eq!(disposition, crate::slots::FailureDisposition::Permanent);
        }
        other => panic!("expected a permanent failure, got {other:?}"),
    }
}
