//! The shell's upload entry points: the top-bar button, the native multi-file picker and
//! window file drops, driven through Rune's real input and file-dialog hooks.
use super::*;
use ente_feature_upload::{ChoicePhase, UploadUiState};
use rune::{Env, FileDialogKind, Runtime};
use std::path::PathBuf;

const FRAME: f64 = 1.0 / 60.0;

fn runtime() -> Runtime<State> {
    ente_ui::fonts::register();
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = configure_app(
        App::new(spec()).init(|| {
            let mut state = State::new(
                Gallery::fixture(0).with_manual_decoder(),
                Report::Off,
                MidnightState::Fixed,
                Arc::new(|| jiff::Timestamp::UNIX_EPOCH),
                EngineConfig::Fixture,
            );
            state.auth = fixture_login();
            state
        }),
        Duration::from_secs(30),
    )
    .headless_runtime(space::WINDOW, env);
    settle(&mut rt);
    rt
}

/// Frames until the action queue and the file-dialog callback have run.
fn settle(rt: &mut Runtime<State>) {
    for _ in 0..3 {
        rt.frame(FRAME);
    }
}

fn press_upload(rt: &mut Runtime<State>) {
    let (x, y) = rt.find("upload").expect("upload button");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(rt);
}

fn choosing(rt: &Runtime<State>) -> (Vec<PathBuf>, ChoicePhase) {
    match rt.state.upload.state() {
        UploadUiState::ChoosingCollection { sources, phase, .. } => (sources.clone(), phase.clone()),
        other => panic!("expected ChoosingCollection, got {other:?}"),
    }
}

fn paths(names: &[&str]) -> Vec<PathBuf> {
    names.iter().map(PathBuf::from).collect()
}

#[test]
fn pressing_upload_opens_the_multi_file_picker() {
    let mut rt = runtime();
    press_upload(&mut rt);
    let (kind, _) = rt.file_dialog().expect("picker open");
    assert_eq!(kind, FileDialogKind::Open);
    assert!(rt.file_dialog_multiple(), "Upload selects several files at once");
    assert!(
        matches!(rt.state.upload.state(), UploadUiState::Idle { .. }),
        "the machine waits for the answer"
    );
}

#[test]
fn picker_choice_enters_the_collection_selector_with_the_chosen_paths() {
    let mut rt = runtime();
    press_upload(&mut rt);
    let chosen = paths(&["/fixture/a.jpg", "/fixture/b.png"]);
    rt.resolve_file_dialog_files(Some(chosen.clone()))
        .expect("answer the picker");
    settle(&mut rt);
    let (sources, phase) = choosing(&rt);
    assert_eq!(sources, chosen);
    assert_eq!(phase, ChoicePhase::Choosing);
    assert!(rt.state.upload_effects.is_empty(), "the selector itself starts nothing");
}

#[test]
fn cancelling_the_picker_leaves_the_machine_idle() {
    let mut rt = runtime();
    press_upload(&mut rt);
    rt.resolve_file_dialog_files(None).expect("cancel the picker");
    settle(&mut rt);
    assert!(matches!(
        rt.state.upload.state(),
        UploadUiState::Idle { next_session: 1 }
    ));
}

#[test]
fn dropping_files_on_the_window_feeds_the_machine() {
    let mut rt = runtime();
    let dropped = paths(&["/fixture/drop-1.heic", "/fixture/drop-2.mp4"]);
    rt.drop_files(dropped.clone(), None);
    settle(&mut rt);
    let (sources, phase) = choosing(&rt);
    assert_eq!(sources, dropped);
    assert_eq!(phase, ChoicePhase::Choosing, "no active album, so the selector opens");
    assert!(!rt.state.upload_drop_over, "the drop hint clears");
}

#[test]
fn dragging_files_over_the_window_shows_the_hint_until_they_leave() {
    let mut rt = runtime();
    let (w, h) = space::WINDOW;
    rt.drag_files(paths(&["/fixture/hover.jpg"]), Some((w / 2.0, h / 2.0)));
    settle(&mut rt);
    assert!(rt.state.upload_drop_over);
    assert!(rt.find("upload-drop-overlay").is_some(), "hint overlay");
    rt.drag_files_leave();
    settle(&mut rt);
    assert!(!rt.state.upload_drop_over);
    assert!(rt.find("upload-drop-overlay").is_none());
}

#[test]
fn upload_scenes_mount_the_feature_panel_over_the_shell() {
    for name in ente_feature_upload::fixture::SCENES {
        let mut rt = runtime();
        let apply = spec()
            .scenes
            .iter()
            .find(|(scene, _)| *scene == *name)
            .unwrap_or_else(|| panic!("scene {name} is registered in the app"))
            .1;
        rt.update(|s, _| apply(s));
        settle(&mut rt);
        assert!(rt.find("upload-scrim").is_some(), "{name} mounts the panel");
        let button = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("upload"))
            .expect("upload button");
        assert!(!button.focusable, "{name} holds the Upload button");
    }
}

#[test]
fn closing_the_done_panel_returns_to_idle_and_queues_the_dismissal() {
    let mut rt = runtime();
    let apply = spec()
        .scenes
        .iter()
        .find(|(scene, _)| *scene == "upload-done")
        .expect("upload-done scene is registered in the app")
        .1;
    rt.update(|s, _| apply(s));
    settle(&mut rt);
    let session = match rt.state.upload.state() {
        UploadUiState::Done { session, .. } => *session,
        other => panic!("expected Done, got {other:?}"),
    };
    let (x, y) = rt.find("upload-close").expect("close control");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(&mut rt);
    assert!(matches!(rt.state.upload.state(), UploadUiState::Idle { .. }));
    assert!(
        rt.state
            .upload_effects
            .iter()
            .any(|effect| matches!(effect, ente_feature_upload::UploadUiEffect::DismissSession { session: s } if *s == session)),
        "the link drains the dismissal on its next tick: {:?}",
        rt.state.upload_effects
    );
}

#[test]
fn the_button_and_the_drop_target_stop_while_a_selection_is_open() {
    let mut rt = runtime();
    press_upload(&mut rt);
    let chosen = paths(&["/fixture/a.jpg"]);
    rt.resolve_file_dialog_files(Some(chosen.clone()))
        .expect("answer the picker");
    settle(&mut rt);

    // A disabled control leaves the focus order (`El::disabled`), like MUI's.
    let button = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("upload"))
        .expect("upload button");
    assert!(!button.focusable);

    // A drag while the selector is open does not arm the drop target or the hint.
    let (w, h) = space::WINDOW;
    rt.drag_files(paths(&["/fixture/hover.jpg"]), Some((w / 2.0, h / 2.0)));
    settle(&mut rt);
    assert!(!rt.state.upload_drop_over);
    assert!(rt.find("upload-drop-overlay").is_none());

    // A drop reaches nothing and keeps the selection.
    rt.drop_files(paths(&["/fixture/other.jpg"]), None);
    settle(&mut rt);
    assert_eq!(choosing(&rt).0, chosen);

    // The modal scrim covers the bar while the selector is open, so this click
    // is a backdrop dismissal, not a button press; either way no picker opens.
    press_upload(&mut rt);
    assert!(rt.file_dialog().is_none(), "a disabled button opens nothing");
}

#[test]
fn album_options_filter_kinds_and_sort_in_selector_order() {
    use ente_feature_albums::machine::{AlbumEntry, AlbumKind};

    fn entry(id: i64, name: &str, kind: AlbumKind, pinned: bool) -> AlbumEntry {
        AlbumEntry {
            id,
            name: name.to_string(),
            file_count: 3,
            cover_file_id: None,
            kind,
            pinned,
            updated_us: Some(1000 - id),
        }
    }

    // Entries arrive in overview (updated-desc) order; the mapping drops
    // every kind the upload selector never offers and re-sorts into the
    // selector's own order: uncategorized, pinned, then name A→Z.
    let entries = vec![
        entry(1, "aaa-favourites", AlbumKind::Favourites, false),
        entry(2, "zebra", AlbumKind::Album, false),
        entry(3, "mmm-incoming", AlbumKind::SharedWithMe, false),
        entry(4, "Mango", AlbumKind::SharedByMe, true),
        entry(5, "hhh-hidden", AlbumKind::Hidden, false),
        entry(6, "zzz-uncategorized", AlbumKind::Uncategorized, false),
        entry(7, "sss-shared-fav", AlbumKind::SharedFavourites, false),
        entry(8, "apple", AlbumKind::Album, true),
    ];
    let options = crate::upload_shell::album_options_from(&entries);
    let ids: Vec<i64> = options.iter().map(|o| o.id).collect();
    assert_eq!(ids, [6, 8, 4, 2]);
    assert_eq!(options[0].name, "zzz-uncategorized");
    assert_eq!(options[0].file_count, 3);
}
