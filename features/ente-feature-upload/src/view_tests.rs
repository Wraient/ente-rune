//! Upload panel behaviour pins: every test drives the real
//! [`dispatch`](UploadPanel::dispatch) path (the production `step`, never
//! direct state writes) and asserts on the rendered panel plus the queued
//! effects. No engine, network or filesystem is touched.

use std::path::PathBuf;

use ente_sync::{UploadRefusal, UploadReply, UploadSession};
use ente_ui::tokens::Palette;
use ente_upload::{Failure, JobId, Outcome, Stage};
use rune::{App, AppSpec, Env};

use crate::fixture;
use crate::machine::{FileUiState, UploadUiEffect, UploadUiEvent, UploadUiState};
use crate::view::{AlbumOption, UploadPanel, view};

struct Harness {
    panel: UploadPanel,
    size: (f32, f32),
}

fn lens(h: &mut Harness) -> &mut UploadPanel {
    &mut h.panel
}

fn root(s: &Harness, cx: &mut rune::Cx<Harness>) -> rune::El {
    let p = Palette::for_dark(cx.system_dark());
    view(&s.panel, &fixture::albums(), &p, cx.system_dark(), lens, s.size).unwrap_or_else(rune::el)
}

fn default_harness() -> Harness {
    Harness {
        panel: UploadPanel::new(),
        size: (1170.0, 710.0),
    }
}

fn rendered(panel: UploadPanel, dark: bool) -> rune::Runtime<Harness> {
    ente_ui::fonts::register();
    let size = (1170.0, 710.0);
    let spec = AppSpec {
        setup: None,
        poll: None,
        ..AppSpec::new("Upload Test", size, default_harness, root)
    };
    let mut rt = App::new(spec).init(move || Harness { panel, size }).headless_runtime(
        size,
        Env {
            system_dark: dark,
            scale: 1.0,
        },
    );
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    rt
}

fn texts(rt: &rune::Runtime<Harness>) -> Vec<String> {
    // Exiting elements belong to the previous frame's tree (a press that
    // unmounts the dialog leaves it exiting for one frame); the presented
    // tree is what a screenshot shows.
    rt.elements()
        .into_iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| e.text)
        .collect()
}

fn keys(rt: &rune::Runtime<Harness>) -> Vec<String> {
    rt.elements().into_iter().filter_map(|e| e.key).collect()
}

fn click(rt: &mut rune::Runtime<Harness>, key: &str) {
    let (x, y) = rt
        .find(key)
        .unwrap_or_else(|| panic!("{key} not mounted; keys: {:?}", keys(rt)));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    // Two frames like the desktop screen tests: the first applies the press,
    // the second presents the settled tree without exiting elements.
    rt.frame(2.0 / 60.0);
    rt.frame(3.0 / 60.0);
}

fn session_of(panel: &UploadPanel) -> (UploadSession, Vec<JobId>) {
    match panel.state() {
        UploadUiState::Uploading { session, files, .. }
        | UploadUiState::ConfirmingStop { session, files, .. }
        | UploadUiState::Cancelling { session, files, .. }
        | UploadUiState::Done { session, files, .. } => (*session, files.iter().map(|f| f.job).collect()),
        other => panic!("test needs a session state, got {other:?}"),
    }
}

fn dropped() -> UploadPanel {
    let mut panel = UploadPanel::new();
    panel.dispatch(UploadUiEvent::FilesDropped {
        paths: vec![PathBuf::from("a.jpg"), PathBuf::from("b.mp4")],
        active_collection: Some(11),
    });
    panel
}

#[test]
fn idle_renders_no_panel() {
    // A fresh panel is idle: the official `UploadProgress` renders null when
    // closed (`UploadProgress.tsx:33-37`), so the shell mounts nothing.
    let mut panel = UploadPanel::new();
    assert!(panel.take_effects().is_empty());
    let p = Palette::dark();
    assert!(view::<Harness>(&panel, &fixture::albums(), &p, true, lens, (1170.0, 710.0)).is_none());
}

#[test]
fn every_scene_mounts_a_panel_in_both_themes() {
    // Each named scene reaches its state through dispatch and paints the
    // scrim with a close control; a scene that fails to build or render
    // fails here, in dark and light.
    for name in fixture::SCENES {
        for dark in [true, false] {
            let panel = fixture::scene(name);
            let rt = rendered(panel, dark);
            assert!(rt.find("upload-scrim").is_some(), "{name} paints no panel");
            assert!(rt.find("upload-close").is_some(), "{name} has no close control");
        }
    }
}

#[test]
fn uploading_shows_stage_percent_and_done_rows() {
    let rt = rendered(fixture::scene("upload-uploading"), true);
    let shown = texts(&rt);
    for want in [
        "File upload",
        "Uploading",
        "60%",
        "beach.jpg",
        "pass.png",
        "clip.mp4",
        "Done",
    ] {
        assert!(shown.iter().any(|t| t.contains(want)), "{want} missing from {shown:?}");
    }
}

#[test]
fn over_total_progress_clamps_at_one_hundred() {
    // A larger-than-total sample still lands in state (the machine only
    // drops same-total regressions); the panel must never print "125%".
    let mut panel = dropped();
    let (session, jobs) = session_of(&panel);
    panel.dispatch(UploadUiEvent::EngineReply(UploadReply::Progress {
        session,
        job: jobs[0],
        stage: Stage::Put,
        done: 500,
        total: 400,
    }));
    let rt = rendered(panel, true);
    let shown = texts(&rt);
    assert!(shown.iter().any(|t| t == "100%"), "clamped percent missing: {shown:?}");
    assert!(
        !shown.iter().any(|t| t.contains("125")),
        "unclamped percent leaked: {shown:?}"
    );
}

#[test]
fn stop_dialog_confirm_cancels_the_session() {
    let session = session_of(&fixture::scene("upload-confirm-stop")).0;
    let mut rt = rendered(fixture::scene("upload-confirm-stop"), true);
    assert!(texts(&rt).iter().any(|t| t == "Stop uploads?"));
    click(&mut rt, "upload-confirm-stop");
    let effects = rt.state.panel.take_effects();
    assert!(
        matches!(
            &effects[..],
            [.., UploadUiEffect::CancelSession { session: s }] if *s == session
        ),
        "confirming stop must cancel the session, got {effects:?}"
    );
    assert!(matches!(rt.state.panel.state(), UploadUiState::Cancelling { .. }));
    assert!(
        texts(&rt).iter().any(|t| t.contains("Finishing active")),
        "cancelling must name the wait: {:?}",
        texts(&rt)
    );
}

#[test]
fn stop_dialog_dismiss_restores_uploading_exactly() {
    // Dismissing the dialog returns to the uploading session with no effects
    // (`ConfirmingStop` carries the full session for a lossless restore).
    let mut rt = rendered(fixture::scene("upload-confirm-stop"), true);
    // The scene queues the session start; draining first pins that the
    // dismiss itself emits nothing.
    let _ = rt.state.panel.take_effects();
    click(&mut rt, "upload-keep-uploading");
    assert!(matches!(rt.state.panel.state(), UploadUiState::Uploading { .. }));
    assert!(rt.state.panel.take_effects().is_empty());
    assert!(texts(&rt).iter().any(|t| t == "File upload"));
}

#[test]
fn cancelled_files_count_separately_from_failed() {
    // Stopping settles every open file as Cancelled; the done panel counts
    // them apart from failures (a miscount would offer a retry that the
    // machine answers with nothing).
    let mut panel = dropped();
    let (session, jobs) = session_of(&panel);
    panel.dispatch(UploadUiEvent::CancelRequested);
    panel.dispatch(UploadUiEvent::StopConfirmed);
    for job in jobs {
        panel.dispatch(UploadUiEvent::EngineReply(UploadReply::Cancelled { session, job }));
    }
    assert!(matches!(panel.state(), UploadUiState::Done { .. }));
    let rt = rendered(panel, true);
    let shown = texts(&rt);
    assert!(
        shown.iter().any(|t| t.contains("2 cancelled")),
        "cancelled count missing: {shown:?}"
    );
    assert!(
        rt.find("upload-retry").is_none(),
        "cancelled files must not offer retry"
    );
}

#[test]
fn done_failure_retries_only_failed_files() {
    let mut rt = rendered(fixture::scene("upload-done-retry"), true);
    assert!(texts(&rt).iter().any(|t| t == "Some uploads failed"));
    click(&mut rt, "upload-retry");
    let effects = rt.state.panel.take_effects();
    assert!(
        matches!(&effects[..], [.., UploadUiEffect::RetrySession { job: None, .. }]),
        "retry must reset the session's retryable files, got {effects:?}"
    );
    // The finished and skipped rows keep their states; only the failed file
    // returns to pending (official retry resets only failed files,
    // `Upload.tsx:1085-1112`).
    match rt.state.panel.state() {
        UploadUiState::Uploading { files, .. } => {
            assert!(matches!(files[0].state, FileUiState::Finished { .. }));
            assert_eq!(files[1].state, FileUiState::Pending);
            assert!(matches!(files[2].state, FileUiState::Skipped { .. }));
        }
        other => panic!("retry must return to uploading, got {other:?}"),
    }
}

#[test]
fn done_close_dismisses_the_session() {
    // Finishing the retried file reaches Done; Close returns to idle and the
    // link evicts the retained jobs (`DismissSession`).
    let mut panel = fixture::scene("upload-done-retry");
    let _ = panel.take_effects();
    panel.dispatch(UploadUiEvent::RetryRequested);
    let (session, jobs) = session_of(&panel);
    panel.dispatch(UploadUiEvent::EngineReply(UploadReply::Finished {
        session,
        job: jobs[1],
        outcome: Outcome::Uploaded(7),
    }));
    assert!(matches!(panel.state(), UploadUiState::Done { .. }));
    panel.dispatch(UploadUiEvent::CloseRequested);
    assert!(matches!(panel.state(), UploadUiState::Idle { .. }));
    assert!(
        matches!(
            &panel.take_effects()[..],
            [
                UploadUiEffect::RetrySession { .. },
                UploadUiEffect::DismissSession { .. }
            ]
        ),
        "close must dismiss the session"
    );
}

#[test]
fn oversized_selection_names_the_count() {
    // The engine refuses selections over `MAX_UPLOAD_FILES` with the count;
    // the done panel surfaces it on every row (`TooManyFiles { count }`).
    let mut panel = UploadPanel::new();
    let many: Vec<PathBuf> = (0..65).map(|i| PathBuf::from(format!("f{i}.jpg"))).collect();
    panel.dispatch(UploadUiEvent::FilesDropped {
        paths: many,
        active_collection: Some(11),
    });
    let (session, _) = session_of(&panel);
    panel.dispatch(UploadUiEvent::EngineReply(UploadReply::Refused {
        session,
        job: None,
        reason: UploadRefusal::TooManyFiles { count: 65 },
    }));
    let rt = rendered(panel, true);
    assert!(
        texts(&rt).iter().any(|t| t.contains("Too many files (65)")),
        "refusal count missing: {:?}",
        texts(&rt)
    );
}

#[test]
fn unresolved_and_exhausted_rows_explain_themselves() {
    let mut panel = dropped();
    let (session, jobs) = session_of(&panel);
    panel.dispatch(UploadUiEvent::EngineReply(UploadReply::Unresolved {
        session,
        job: jobs[0],
        reason: Failure::Transient,
    }));
    panel.dispatch(UploadUiEvent::EngineReply(UploadReply::Exhausted {
        session,
        job: jobs[1],
    }));
    let rt = rendered(panel, true);
    let shown = texts(&rt);
    assert!(
        shown.iter().any(|t| t.contains("Couldn't confirm upload")),
        "unresolved hint missing: {shown:?}"
    );
    // Unresolved settles the display (the session reaches Done) but stays
    // retryable, so the done panel still offers the retry control.
    assert!(
        rt.find("upload-retry").is_some(),
        "unresolved files must keep the retry control"
    );
}

#[test]
fn exhausted_files_are_terminal_and_never_retried() {
    // Exhausted is terminal and never retryable: the done panel offers Close
    // but no retry control.
    let mut panel = dropped();
    let (session, jobs) = session_of(&panel);
    for job in jobs {
        panel.dispatch(UploadUiEvent::EngineReply(UploadReply::Exhausted { session, job }));
    }
    assert!(matches!(panel.state(), UploadUiState::Done { .. }));
    let rt = rendered(panel, true);
    assert!(
        texts(&rt).iter().any(|t| t.contains("Upload failed")),
        "exhausted rows must name the failure: {:?}",
        texts(&rt)
    );
    assert!(
        rt.find("upload-retry").is_none(),
        "exhausted files must not offer retry"
    );
}

#[test]
fn albums_fixture_is_nonempty() {
    // The choice scenes need at least one album to render rows.
    let albums: Vec<AlbumOption> = fixture::albums();
    assert!(!albums.is_empty());
    assert!(albums.iter().any(|a| a.name == "Camera"));
}
