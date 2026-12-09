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
use crate::machine::{ChoicePhase, FileUiState, UploadUiEffect, UploadUiEvent, UploadUiState};
use crate::view::{AlbumOption, UploadPanel, view};

struct Harness {
    panel: UploadPanel,
    size: (f32, f32),
    albums: Vec<AlbumOption>,
}

fn lens(h: &mut Harness) -> &mut UploadPanel {
    &mut h.panel
}

fn root(s: &Harness, cx: &mut rune::Cx<Harness>) -> rune::El {
    let p = Palette::for_dark(cx.system_dark());
    view(&s.panel, &s.albums, &p, cx.system_dark(), lens, s.size).unwrap_or_else(rune::el)
}

fn default_harness() -> Harness {
    Harness {
        panel: UploadPanel::new(),
        size: (1170.0, 710.0),
        albums: fixture::albums(),
    }
}

fn rendered(panel: UploadPanel, dark: bool) -> rune::Runtime<Harness> {
    rendered_with(panel, fixture::albums(), dark)
}

fn rendered_with(panel: UploadPanel, albums: Vec<AlbumOption>, dark: bool) -> rune::Runtime<Harness> {
    ente_ui::fonts::register();
    let size = (1170.0, 710.0);
    let spec = AppSpec {
        setup: None,
        poll: None,
        ..AppSpec::new("Upload Test", size, default_harness, root)
    };
    let mut rt = App::new(spec)
        .init(move || Harness { panel, size, albums })
        .headless_runtime(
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
fn choosing_lists_albums_and_the_new_album_entry() {
    let rt = rendered(fixture::scene("upload-choosing"), true);
    let shown = texts(&rt);
    for want in [
        "Upload to album",
        "New album",
        "Camera",
        "Trip to the hills",
        "Family",
        "1204 items",
        "1 item",
    ] {
        assert!(shown.iter().any(|t| t == want), "{want} missing from {shown:?}");
    }
}

#[test]
fn choosing_an_album_starts_the_session() {
    let mut rt = rendered(fixture::scene("upload-choosing"), true);
    click(&mut rt, "upload-album-12");
    let effects = rt.state.panel.take_effects();
    assert!(
        matches!(&effects[..], [.., UploadUiEffect::StartSession { collection: 12, .. }]),
        "choosing an album must start the session, got {effects:?}"
    );
    assert!(matches!(rt.state.panel.state(), UploadUiState::Uploading { .. }));
}

#[test]
fn new_album_create_reaches_uploading_on_answer() {
    // The U4 link turns the engine's `CollectionCreated` into this event; the
    // panel applies it through the real step and starts the session.
    let mut panel = fixture::scene("upload-creating");
    let attempt = match panel.state() {
        UploadUiState::ChoosingCollection {
            phase: crate::machine::ChoicePhase::Creating { attempt, .. },
            ..
        } => *attempt,
        other => panic!("creating scene lost its phase: {other:?}"),
    };
    panel.dispatch(UploadUiEvent::CollectionCreated {
        attempt,
        collection: 42,
    });
    let effects = panel.take_effects();
    assert!(
        matches!(&effects[..], [.., UploadUiEffect::StartSession { collection: 42, .. }]),
        "created collection must start the session, got {effects:?}"
    );
    assert!(matches!(panel.state(), UploadUiState::Uploading { .. }));
}

#[test]
fn create_failure_keeps_the_name_and_retries() {
    let mut rt = rendered(fixture::scene("upload-create-failed"), true);
    let shown = texts(&rt);
    assert!(
        shown.iter().any(|t| t.contains("Couldn't create")),
        "failed create must explain itself: {shown:?}"
    );
    assert!(
        shown.iter().any(|t| t.contains("Trip to the hills")),
        "the typed name must survive for retry: {shown:?}"
    );
    click(&mut rt, "upload-album-create");
    let effects = rt.state.panel.take_effects();
    assert!(
        matches!(&effects[..], [.., UploadUiEffect::CreateCollection { .. }]),
        "retry must re-emit the create, got {effects:?}"
    );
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

fn choosing_panel() -> UploadPanel {
    let mut panel = UploadPanel::new();
    panel.dispatch(UploadUiEvent::UploadRequested);
    panel.dispatch(UploadUiEvent::PickerChosen {
        paths: vec![PathBuf::from("a.jpg")],
    });
    assert!(matches!(panel.state(), UploadUiState::ChoosingCollection { .. }));
    panel
}

#[test]
fn choice_lists_exactly_the_given_albums() {
    // The shell passes only user-owned albums (shared collections are
    // filtered at the mapping, a recorded parity gap); the surface lists
    // exactly what it is given — no synthetic entries, no drops.
    let owned = vec![
        AlbumOption {
            id: 1,
            name: "Camera".to_string(),
            file_count: 3,
        },
        AlbumOption {
            id: 2,
            name: "Trip".to_string(),
            file_count: 1,
        },
    ];
    let rt = rendered_with(choosing_panel(), owned, true);
    let shown = texts(&rt);
    assert!(shown.iter().any(|t| t == "Camera"));
    assert!(shown.iter().any(|t| t == "Trip"));
    let rows: Vec<String> = keys(&rt)
        .into_iter()
        .filter(|k| {
            k.strip_prefix("upload-album-")
                .is_some_and(|rest| rest.parse::<i64>().is_ok())
        })
        .collect();
    assert_eq!(rows, vec!["upload-album-1".to_string(), "upload-album-2".to_string()]);
}

#[test]
fn choice_with_no_albums_names_the_create_entry() {
    let rt = rendered_with(choosing_panel(), Vec::new(), true);
    let shown = texts(&rt);
    assert!(
        shown.iter().any(|t| t.contains("No albums yet")),
        "empty choice must point at creation: {shown:?}"
    );
    assert!(rt.find("upload-album-create").is_some());
}

#[test]
fn long_album_list_scrolls_the_last_row_into_view() {
    // 60 albums overflow the 320 pt cap; the viewport (not an unbounded
    // inner box) scrolls, so a wheel reaches the last row and it paints
    // under its own position.
    let owned: Vec<AlbumOption> = (0..60)
        .map(|i| AlbumOption {
            id: i,
            name: format!("Album {i:02}"),
            file_count: i as u64,
        })
        .collect();
    let mut rt = rendered_with(choosing_panel(), owned, true);
    let viewport = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("upload-albums"))
        .expect("album list viewport mounts");
    assert!(
        viewport.rect[3] <= 320.5,
        "viewport must be capped, got {:?}",
        viewport.rect
    );
    let last_key = "upload-album-59";
    let last = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(last_key))
        .expect("last row mounts");
    assert!(
        last.rect[1] + last.rect[3] > viewport.rect[1] + viewport.rect[3] + 100.0,
        "60 rows must overflow the cap, last {last:?} vs viewport {viewport:?}"
    );
    assert_eq!(
        rt.scroll_at_bottom("upload-albums"),
        Some(false),
        "an overflowing list must not start at the bottom"
    );
    let (vcx, vcy) = (
        viewport.rect[0] + viewport.rect[2] / 2.0,
        viewport.rect[1] + viewport.rect[3] / 2.0,
    );
    let mut bottom = false;
    for _ in 0..60 {
        rt.wheel(vcx, vcy, -240.0);
        rt.frame(1.0 / 60.0);
        if rt.scroll_at_bottom("upload-albums") == Some(true) {
            bottom = true;
            break;
        }
    }
    assert!(bottom, "wheel never reached the bottom of the album list");
    let (x, y) = rt.find(last_key).expect("last row has no position after scrolling");
    assert!(
        rt.contains(last_key, x, y),
        "the last row must paint under its own position after scrolling"
    );
}

#[test]
fn name_buffer_clears_when_leaving_choice() {
    // The next upload in the same run must open with an empty name field:
    // leaving the choice state wipes the buffer, so a stale name can never
    // arm Create for an unrelated session.
    let mut panel = choosing_panel();
    panel.set_name("Trip");
    panel.dispatch(UploadUiEvent::CollectionChosen { collection: 1 });
    assert!(matches!(panel.state(), UploadUiState::Uploading { .. }));
    assert_eq!(panel.name_text(), "");
    // A failed create stays in ChoosingCollection, so the typed name
    // survives for retry.
    let mut retry = choosing_panel();
    retry.set_name("Trip");
    retry.dispatch(UploadUiEvent::NewAlbumNamed {
        name: "Trip".to_string(),
    });
    let attempt = match retry.state() {
        UploadUiState::ChoosingCollection {
            phase: ChoicePhase::Creating { attempt, .. },
            ..
        } => *attempt,
        other => panic!("creating choice lost its phase: {other:?}"),
    };
    retry.dispatch(UploadUiEvent::CollectionCreateFailed { attempt });
    assert!(matches!(retry.state(), UploadUiState::ChoosingCollection { .. }));
    assert_eq!(retry.name_text(), "Trip");
}

#[test]
fn session_percent_never_rewinds_across_stages_and_files() {
    // F1: the session bar counts finished files at full weight and never
    // resets at a stage or file boundary (the aggregate used to sum only the
    // current stages' bytes, rewinding on every transition).
    let mut panel = dropped();
    let (session, jobs) = session_of(&panel);
    let mut seen = vec![panel.session_percent()];
    push_reply(&mut panel, &mut seen, session, jobs[0], Stage::Hash, 100, 100);
    push_reply(&mut panel, &mut seen, session, jobs[0], Stage::Encrypt, 5, 100);
    push_reply(&mut panel, &mut seen, session, jobs[0], Stage::Put, 10, 117);
    panel.dispatch(UploadUiEvent::EngineReply(UploadReply::Finished {
        session,
        job: jobs[0],
        outcome: Outcome::Uploaded(1),
    }));
    seen.push(panel.session_percent());
    push_reply(&mut panel, &mut seen, session, jobs[1], Stage::Put, 50, 100);
    panel.dispatch(UploadUiEvent::EngineReply(UploadReply::Finished {
        session,
        job: jobs[1],
        outcome: Outcome::Uploaded(2),
    }));
    seen.push(panel.session_percent());
    assert_eq!(seen, vec![0, 50, 50, 50, 50, 75, 100]);
    for pair in seen.windows(2) {
        assert!(pair[1] >= pair[0], "session bar rewound: {seen:?}");
    }
}

fn push_reply(
    panel: &mut UploadPanel,
    seen: &mut Vec<u64>,
    session: UploadSession,
    job: JobId,
    stage: Stage,
    done: u64,
    total: u64,
) {
    panel.dispatch(UploadUiEvent::EngineReply(UploadReply::Progress {
        session,
        job,
        stage,
        done,
        total,
    }));
    seen.push(panel.session_percent());
}

#[test]
fn long_file_list_scrolls_the_last_row_into_view() {
    // F2: 12 rows overflow the 181 pt active cap; the viewport (not an
    // unbounded inner box) scrolls, so a wheel reaches the last row and it
    // paints inside the window.
    let mut panel = UploadPanel::new();
    let many: Vec<PathBuf> = (0..12).map(|i| PathBuf::from(format!("photo{i:02}.jpg"))).collect();
    panel.dispatch(UploadUiEvent::FilesDropped {
        paths: many,
        active_collection: Some(11),
    });
    let (_, jobs) = session_of(&panel);
    let last_key = format!("upload-file-{}", jobs[11].get());
    let mut rt = rendered(panel, true);
    let viewport = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("upload-rows"))
        .expect("rows viewport mounts");
    assert!(
        viewport.rect[3] <= 181.5,
        "viewport must be capped, got {:?}",
        viewport.rect
    );
    let last = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(last_key.as_str()))
        .expect("last row mounts");
    assert!(
        last.rect[1] + last.rect[3] > viewport.rect[1] + viewport.rect[3] + 100.0,
        "12 rows must overflow the cap, last {last:?} vs viewport {viewport:?}"
    );
    assert_eq!(
        rt.scroll_at_bottom("upload-rows"),
        Some(false),
        "an overflowing list must not start at the bottom"
    );
    let (vcx, vcy) = (
        viewport.rect[0] + viewport.rect[2] / 2.0,
        viewport.rect[1] + viewport.rect[3] / 2.0,
    );
    let mut bottom = false;
    for _ in 0..60 {
        rt.wheel(vcx, vcy, -240.0);
        rt.frame(1.0 / 60.0);
        if rt.scroll_at_bottom("upload-rows") == Some(true) {
            bottom = true;
            break;
        }
    }
    assert!(bottom, "wheel never reached the bottom of the file list");
    let (x, y) = rt.find(&last_key).expect("last row has no position after scrolling");
    assert!(
        rt.contains(&last_key, x, y),
        "the last row must paint under its own position after scrolling"
    );
}

#[test]
fn already_present_counts_as_skipped() {
    // F3: the official counts an already-present file as skipped, not
    // completed (`upload-progress-stats.ts:35-47`); the row still says
    // "Already uploaded".
    let mut panel = dropped();
    let (session, jobs) = session_of(&panel);
    for job in jobs {
        panel.dispatch(UploadUiEvent::EngineReply(UploadReply::Finished {
            session,
            job,
            outcome: Outcome::AlreadyPresent(9),
        }));
    }
    assert!(matches!(panel.state(), UploadUiState::Done { .. }));
    let rt = rendered(panel, true);
    let shown = texts(&rt);
    assert!(
        shown.iter().any(|t| t == "0 uploaded · 2 skipped"),
        "duplicates must count as skipped, not uploaded: {shown:?}"
    );
    assert!(
        shown.iter().filter(|t| *t == "Already uploaded").count() == 2,
        "both rows name the duplicate: {shown:?}"
    );
    assert!(
        shown.iter().any(|t| t == "Your upload is done!"),
        "a fully skipped session still completes: {shown:?}"
    );
}

#[test]
fn added_to_collection_counts_as_completed() {
    // The link-into-album outcome is the arrival the user asked for, so it
    // counts as Completed here (unlike the official's `addedSymlink`, which
    // no stat list includes); the row text stays explicit.
    let mut panel = dropped();
    let (session, jobs) = session_of(&panel);
    panel.dispatch(UploadUiEvent::EngineReply(UploadReply::Finished {
        session,
        job: jobs[0],
        outcome: Outcome::AddedToCollection(77),
    }));
    panel.dispatch(UploadUiEvent::EngineReply(UploadReply::Finished {
        session,
        job: jobs[1],
        outcome: Outcome::Uploaded(78),
    }));
    assert!(matches!(panel.state(), UploadUiState::Done { .. }));
    let shown = texts(&rendered(panel, true));
    assert!(
        shown.iter().any(|t| t == "2 uploaded"),
        "linked files count as completed: {shown:?}"
    );
    assert!(
        shown.iter().any(|t| t == "Added to album"),
        "the link row names itself: {shown:?}"
    );
}

#[test]
fn stopped_session_titles_upload_stopped() {
    // F4: a stop with completed files and no failures is "Upload stopped",
    // never "Some uploads failed" above a Failed tile of 0.
    let mut panel = dropped();
    let (session, jobs) = session_of(&panel);
    panel.dispatch(UploadUiEvent::EngineReply(UploadReply::Finished {
        session,
        job: jobs[0],
        outcome: Outcome::Uploaded(1),
    }));
    panel.dispatch(UploadUiEvent::CancelRequested);
    panel.dispatch(UploadUiEvent::StopConfirmed);
    panel.dispatch(UploadUiEvent::EngineReply(UploadReply::Cancelled {
        session,
        job: jobs[1],
    }));
    assert!(matches!(panel.state(), UploadUiState::Done { .. }));
    let shown = texts(&rendered(panel, true));
    assert!(
        shown.iter().any(|t| t == "Upload stopped"),
        "stopped sessions need their own title: {shown:?}"
    );
    let counts = shown.iter().find(|t| t.contains("cancelled")).expect("counts line");
    assert!(
        !counts.to_lowercase().contains("fail"),
        "no failure wording without failures: {shown:?}"
    );
}
