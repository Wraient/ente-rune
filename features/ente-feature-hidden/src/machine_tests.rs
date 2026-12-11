//! Transition pins for both machines; ignored stubs name the slices that land
//! the engine execution (H1), screens (H2) and shell wiring (H3).

use ente_sync::{LibraryVisibility, MutateFailure, MutateReply};

use crate::machine::{
    AUTH_WINDOW_MICROS, HiddenGateEffect, HiddenGateEvent, HiddenGateState, HiddenOpsEffect, HiddenOpsEvent,
    HiddenOpsState, PendingOp, SelectionFile,
};
use crate::step::{step_hidden_gate, step_hidden_ops};

fn sel(ids: &[i64], owner: i64) -> Vec<SelectionFile> {
    ids.iter().map(|&id| SelectionFile { id, owner_id: owner }).collect()
}

#[test]
fn gate_enter_from_locked_prompts_then_opens_on_answer() {
    let mut s = HiddenGateState::default();
    let fx = step_hidden_gate(
        &mut s,
        HiddenGateEvent::EnterRequested {
            now_micros: 100,
            already_inside: false,
        },
    );
    assert_eq!(fx, vec![HiddenGateEffect::RequestReauth { attempt: 1 }]);
    let fx = step_hidden_gate(
        &mut s,
        HiddenGateEvent::ReauthAnswered {
            attempt: 1,
            ok: true,
            now_micros: 200,
        },
    );
    assert_eq!(fx, vec![HiddenGateEffect::EnterHidden]);
    assert_eq!(
        s,
        HiddenGateState::Unlocked {
            authenticated_at: 200,
            next_attempt: 2
        }
    );
}

#[test]
fn gate_reentry_within_window_skips_prompt_after_window_reprompts() {
    let mut s = HiddenGateState::Unlocked {
        authenticated_at: 0,
        next_attempt: 2,
    };
    let fx = step_hidden_gate(
        &mut s,
        HiddenGateEvent::EnterRequested {
            now_micros: AUTH_WINDOW_MICROS,
            already_inside: false,
        },
    );
    assert_eq!(fx, vec![HiddenGateEffect::EnterHidden]);
    let fx = step_hidden_gate(
        &mut s,
        HiddenGateEvent::EnterRequested {
            now_micros: AUTH_WINDOW_MICROS + 1,
            already_inside: false,
        },
    );
    assert_eq!(fx, vec![HiddenGateEffect::RequestReauth { attempt: 2 }]);
}

#[test]
fn gate_backwards_clock_step_is_expired_not_valid() {
    let mut s = HiddenGateState::Unlocked {
        authenticated_at: 1_000_000_000,
        next_attempt: 3,
    };
    let fx = step_hidden_gate(
        &mut s,
        HiddenGateEvent::EnterRequested {
            now_micros: 0,
            already_inside: false,
        },
    );
    assert_eq!(fx, vec![HiddenGateEffect::RequestReauth { attempt: 3 }]);
}

#[test]
fn gate_already_inside_is_ignored_while_locked_or_prompting() {
    let mut s = HiddenGateState::Locked { next_attempt: 1 };
    let fx = step_hidden_gate(
        &mut s,
        HiddenGateEvent::EnterRequested {
            now_micros: 10,
            already_inside: true,
        },
    );
    assert_eq!(fx, vec![HiddenGateEffect::RequestReauth { attempt: 1 }]);
    let fx = step_hidden_gate(
        &mut s,
        HiddenGateEvent::EnterRequested {
            now_micros: 20,
            already_inside: true,
        },
    );
    assert!(fx.is_empty());
    assert_eq!(
        s,
        HiddenGateState::Prompting {
            attempt: 1,
            next_attempt: 2
        }
    );
}

#[test]
fn gate_failed_answer_stays_prompting_stale_answer_changes_nothing() {
    let mut s = HiddenGateState::Prompting {
        attempt: 3,
        next_attempt: 4,
    };
    let fx = step_hidden_gate(
        &mut s,
        HiddenGateEvent::ReauthAnswered {
            attempt: 9,
            ok: true,
            now_micros: 10,
        },
    );
    assert!(fx.is_empty());
    assert_eq!(
        s,
        HiddenGateState::Prompting {
            attempt: 3,
            next_attempt: 4
        }
    );
    let fx = step_hidden_gate(
        &mut s,
        HiddenGateEvent::ReauthAnswered {
            attempt: 3,
            ok: false,
            now_micros: 10,
        },
    );
    assert!(fx.is_empty());
    assert_eq!(
        s,
        HiddenGateState::Prompting {
            attempt: 3,
            next_attempt: 4
        }
    );
}

#[test]
fn gate_dismiss_relocks_exit_keeps_window_session_end_clears() {
    let mut s = HiddenGateState::Prompting {
        attempt: 1,
        next_attempt: 2,
    };
    step_hidden_gate(&mut s, HiddenGateEvent::ReauthDismissed { attempt: 1 });
    assert_eq!(s, HiddenGateState::Locked { next_attempt: 2 });
    let mut s = HiddenGateState::Unlocked {
        authenticated_at: 5,
        next_attempt: 2,
    };
    // Navigation away keeps the authentication inside its window...
    step_hidden_gate(&mut s, HiddenGateEvent::ExitRequested);
    let fx = step_hidden_gate(
        &mut s,
        HiddenGateEvent::EnterRequested {
            now_micros: 6,
            already_inside: false,
        },
    );
    assert_eq!(fx, vec![HiddenGateEffect::EnterHidden]);
    // ...but sign-out forgets it.
    step_hidden_gate(&mut s, HiddenGateEvent::SessionEnded);
    assert_eq!(s, HiddenGateState::Locked { next_attempt: 2 });
}

#[test]
fn hide_files_filters_to_owned_and_sends_only_owned_files() {
    let mut s = HiddenOpsState::default();
    let mut files = sel(&[1, 2], 7);
    files.push(SelectionFile { id: 3, owner_id: 8 });
    let fx = step_hidden_ops(&mut s, HiddenOpsEvent::HideFilesRequested { files, user_id: 7 });
    assert_eq!(
        fx,
        vec![HiddenOpsEffect::HideFiles {
            attempt: 1,
            files: vec![1, 2]
        }]
    );
    let fx = step_hidden_ops(
        &mut s,
        HiddenOpsEvent::EngineReply(MutateReply::FilesHidden { attempt: 1 }),
    );
    assert!(fx.is_empty());
    assert_eq!(s, HiddenOpsState::Idle { next_attempt: 2 });
}

#[test]
fn empty_owned_selection_is_a_noop_everywhere() {
    let mut s = HiddenOpsState::default();
    for ev in [
        HiddenOpsEvent::HideFilesRequested {
            files: sel(&[1], 8),
            user_id: 7,
        },
        HiddenOpsEvent::UnhideFilesRequested {
            files: vec![],
            user_id: 7,
        },
    ] {
        let fx = step_hidden_ops(&mut s, ev);
        assert!(fx.is_empty());
        assert_eq!(s, HiddenOpsState::Idle { next_attempt: 1 });
    }
}

#[test]
fn unhide_waits_for_destination_then_sends_it() {
    let mut s = HiddenOpsState::default();
    let fx = step_hidden_ops(
        &mut s,
        HiddenOpsEvent::UnhideFilesRequested {
            files: sel(&[5], 7),
            user_id: 7,
        },
    );
    assert!(fx.is_empty());
    assert_eq!(
        s,
        HiddenOpsState::ChoosingDestination {
            files: vec![5],
            selector: 1,
            next_attempt: 2
        }
    );
    // A cancelled selector's late choice must not land in this one.
    let fx = step_hidden_ops(
        &mut s,
        HiddenOpsEvent::DestinationChosen {
            selector: 99,
            collection: 42,
        },
    );
    assert!(fx.is_empty());
    assert_eq!(
        s,
        HiddenOpsState::ChoosingDestination {
            files: vec![5],
            selector: 1,
            next_attempt: 2
        }
    );
    let fx = step_hidden_ops(
        &mut s,
        HiddenOpsEvent::DestinationChosen {
            selector: 1,
            collection: 42,
        },
    );
    assert_eq!(
        fx,
        vec![HiddenOpsEffect::UnhideFiles {
            attempt: 2,
            collection: 42,
            files: vec![5]
        }]
    );
}

#[test]
fn album_hide_unhide_send_hidden_and_visible() {
    let mut s = HiddenOpsState::default();
    let fx = step_hidden_ops(&mut s, HiddenOpsEvent::HideAlbumRequested { collection: 9 });
    assert_eq!(
        fx,
        vec![HiddenOpsEffect::SetCollectionVisibility {
            attempt: 1,
            collection: 9,
            visibility: LibraryVisibility::Hidden
        }]
    );
    step_hidden_ops(
        &mut s,
        HiddenOpsEvent::EngineReply(MutateReply::CollectionVisibilitySet {
            attempt: 1,
            collection: 9,
        }),
    );
    let fx = step_hidden_ops(&mut s, HiddenOpsEvent::UnhideAlbumRequested { collection: 9 });
    assert_eq!(
        fx,
        vec![HiddenOpsEffect::SetCollectionVisibility {
            attempt: 2,
            collection: 9,
            visibility: LibraryVisibility::Visible
        }]
    );
}

#[test]
fn stale_and_foreign_replies_change_nothing_failed_retries_fresh() {
    let mut s = HiddenOpsState::Pending {
        attempt: 4,
        op: PendingOp::HideFiles { files: vec![1] },
        next_attempt: 5,
    };
    for reply in [
        MutateReply::FilesHidden { attempt: 99 },
        MutateReply::FilesUnhidden {
            attempt: 4,
            collection: 2,
        },
    ] {
        let fx = step_hidden_ops(&mut s, HiddenOpsEvent::EngineReply(reply));
        assert!(fx.is_empty());
        assert!(matches!(s, HiddenOpsState::Pending { attempt: 4, .. }));
    }
    step_hidden_ops(
        &mut s,
        HiddenOpsEvent::EngineReply(MutateReply::Failed {
            attempt: 4,
            reason: MutateFailure::Transient,
        }),
    );
    assert!(matches!(s, HiddenOpsState::Failed { .. }));
    let fx = step_hidden_ops(&mut s, HiddenOpsEvent::RetryRequested);
    assert_eq!(
        fx,
        vec![HiddenOpsEffect::HideFiles {
            attempt: 5,
            files: vec![1]
        }]
    );
}

#[test]
#[ignore = "H1: engine move-files execution behind a mock server"]
fn engine_hide_moves_owned_memberships_to_default_hidden() {}

#[test]
#[ignore = "H1: engine unhide groups by source and clears legacy own-hidden"]
fn engine_unhide_moves_to_destination() {}

#[test]
#[ignore = "H2: Hidden screens over Query::Hidden and Albums{Hidden}"]
fn hidden_screens_page_and_offer_unhide() {}

#[test]
#[ignore = "H3: shell wiring, gate dialog, serialized mutation routing"]
fn shell_wires_gate_and_ops() {}
