//! Hidden view behaviour over the screen model: filtering, navigation intents, selection
//! membership and the secure password submit. These pin user-visible outcomes, not builder
//! wiring; paging lives in the shell (H3).

#![forbid(unsafe_code)]

use ente_store::File as StoreFile;
use ente_sync::{AlbumSort, AlbumSummary, CollectionKind, MutateReply, Share, SourcedFile};

use crate::fixture::{self, ALBUM_TRAVEL, DEFAULT_HIDDEN, USER_ID};
use crate::machine::AUTH_WINDOW_MICROS;
use crate::machine::{
    HiddenGateEffect, HiddenGateEvent, HiddenGateState, HiddenOpsEffect, HiddenOpsEvent, HiddenOpsState,
    HiddenPasswordEvent, HiddenPasswordHint, HiddenPasswordPhase, HiddenPasswordShown, SelectionFile,
};
use crate::screen::{
    HiddenActionEffect, HiddenAlbum, HiddenBody, HiddenItem, HiddenNavEffect, HiddenScreen, hidden_albums,
};

const ALBUM_FAMILY: i64 = 32;

fn item(id: i64, collection_id: i64) -> HiddenItem {
    HiddenItem {
        file: StoreFile {
            id,
            owner_id: USER_ID,
            title: format!("photo-{id}.jpg"),
            creation_time: 1_700_000_000_000_000 - id * 1_000_000,
            kind: "image".into(),
            width: Some(4000),
            height: Some(3000),
            visibility: "hidden".into(),
        },
        collection_id,
    }
}

fn summary(id: i64, kind: CollectionKind, name: &str) -> AlbumSummary {
    AlbumSummary {
        id,
        kind,
        name: name.into(),
        owner_id: USER_ID,
        share: Share::Owned,
        file_count: 2,
        cover: None,
        latest_file: None,
        updation_time: 0,
        archived: false,
        pinned: false,
        sharee_pinned: false,
        asc: false,
        sort_by: AlbumSort::Date,
    }
}

fn album(id: i64, name: &str) -> HiddenAlbum {
    HiddenAlbum {
        id,
        name: name.into(),
        file_count: 2,
        cover: None,
        owner_id: USER_ID,
    }
}

fn overview() -> HiddenBody {
    HiddenBody::Overview {
        items: vec![item(1, DEFAULT_HIDDEN), item(2, DEFAULT_HIDDEN)],
        total: 2,
        albums: vec![album(ALBUM_TRAVEL, "Travel"), album(ALBUM_FAMILY, "Family")],
    }
}

fn ready() -> HiddenScreen {
    let mut screen = HiddenScreen::new(USER_ID);
    screen.resized(1170.0);
    screen.set_body(overview());
    screen
}

fn selector_of(screen: &HiddenScreen) -> u64 {
    match screen.ops {
        HiddenOpsState::ChoosingDestination { selector, .. } => selector,
        _ => panic!("expected the destination selector"),
    }
}

#[test]
fn hidden_album_rows_filter_the_default_hidden_summary() {
    let rows = [
        summary(DEFAULT_HIDDEN, CollectionKind::Hidden, "Hidden"),
        summary(ALBUM_TRAVEL, CollectionKind::Album, "Travel"),
        summary(33, CollectionKind::Folder, "Folder"),
        summary(34, CollectionKind::Album, "Archived"),
    ];
    let cards = hidden_albums(&rows);
    assert_eq!(cards.len(), 3);
    assert!(cards.iter().all(|album| album.id != DEFAULT_HIDDEN));
    assert_eq!(cards[0].name, "Travel");
}

#[test]
fn the_body_exposes_the_list_that_is_showing() {
    let screen = ready();
    assert_eq!(screen.body.items().len(), 2);
    assert_eq!(screen.body.albums().len(), 2);
    assert_eq!(screen.body.total(), 2);
    assert_eq!(screen.body.open_album(), None);

    let mut screen = screen;
    screen.set_body(HiddenBody::Album {
        album: album(ALBUM_TRAVEL, "Travel"),
        items: vec![item(7, ALBUM_TRAVEL), item(8, ALBUM_TRAVEL)],
    });
    assert_eq!(screen.body.open_album().map(|album| album.id), Some(ALBUM_TRAVEL));
    assert_eq!(screen.body.items().len(), 2);
    assert!(screen.body.albums().is_empty());
    assert_eq!(screen.body.total(), 2);
}

#[test]
fn a_body_refresh_keeps_listed_memberships_and_drops_the_rest() {
    let mut screen = ready();
    screen.toggle_selection(&item(1, DEFAULT_HIDDEN));
    screen.set_body(HiddenBody::Overview {
        items: vec![item(1, DEFAULT_HIDDEN), item(3, DEFAULT_HIDDEN)],
        total: 3,
        albums: Vec::new(),
    });
    assert_eq!(
        screen.selection,
        vec![SelectionFile {
            id: 1,
            owner_id: USER_ID,
            collection_id: DEFAULT_HIDDEN
        }]
    );
    screen.set_body(HiddenBody::Album {
        album: album(ALBUM_TRAVEL, "Travel"),
        items: vec![item(7, ALBUM_TRAVEL)],
    });
    assert!(screen.selection.is_empty(), "another list drops the selection");
}

#[test]
fn album_cards_and_back_request_host_navigation() {
    let mut screen = ready();
    screen.open_album(ALBUM_TRAVEL);
    screen.back();
    assert_eq!(
        screen.outbox_nav,
        vec![HiddenNavEffect::OpenAlbum { id: ALBUM_TRAVEL }, HiddenNavEffect::Back]
    );
    assert_eq!(fixture::nav_name(HiddenNavEffect::Back), "back");
}

#[test]
fn unhide_carries_each_selected_membership_and_opens_the_selector() {
    let mut screen = ready();
    screen.toggle_selection(&item(1, DEFAULT_HIDDEN));
    screen.request_unhide();
    assert!(matches!(screen.ops, HiddenOpsState::ChoosingDestination { .. }));
    let selector = selector_of(&screen);
    // A cancelled selector cannot deliver into this one.
    screen.choose_destination(selector + 1, 21);
    assert!(screen.outbox_ops.is_empty());
    screen.choose_destination(selector, 22);
    let (attempt, collection, files) = match screen.outbox_ops.as_slice() {
        [
            HiddenOpsEffect::UnhideFiles {
                attempt,
                collection,
                files,
            },
        ] => (*attempt, *collection, files.clone()),
        other => panic!("expected one unhide effect, got {other:?}"),
    };
    assert_eq!(collection, 22);
    assert_eq!(
        files,
        vec![SourcedFile {
            id: 1,
            collection: DEFAULT_HIDDEN
        }]
    );
    assert!(matches!(screen.ops, HiddenOpsState::Pending { .. }));
    // Success clears the selection through the same screen event path.
    screen.update_ops(HiddenOpsEvent::EngineReply(MutateReply::FilesUnhidden {
        attempt,
        collection: 22,
    }));
    assert!(matches!(screen.ops, HiddenOpsState::Idle { .. }));
    assert!(screen.selection.is_empty());
}

#[test]
fn move_to_trash_requests_the_shells_existing_trash_path() {
    let mut screen = ready();
    screen.toggle_selection(&item(1, DEFAULT_HIDDEN));
    screen.move_to_trash();
    assert_eq!(
        screen.outbox_actions,
        vec![HiddenActionEffect::MoveToTrash {
            files: vec![SelectionFile {
                id: 1,
                owner_id: USER_ID,
                collection_id: DEFAULT_HIDDEN
            }]
        }]
    );
}

#[test]
fn hidden_mode_selection_survives_a_cancelled_unhide() {
    let mut screen = ready();
    screen.toggle_selection(&item(1, DEFAULT_HIDDEN));
    screen.request_unhide();
    let selector = selector_of(&screen);
    screen.push_ops(HiddenOpsEvent::DestinationCancelled { selector });
    assert!(matches!(screen.ops, HiddenOpsState::Idle { .. }));
    assert_eq!(screen.selection.len(), 1, "Cancel keeps the selection");
}

#[test]
fn a_failed_unhide_keeps_the_operation_for_retry() {
    let mut screen = ready();
    screen.toggle_selection(&item(1, DEFAULT_HIDDEN));
    screen.request_unhide();
    let selector = selector_of(&screen);
    screen.choose_destination(selector, 21);
    let attempt = match screen.outbox_ops.as_slice() {
        [HiddenOpsEffect::UnhideFiles { attempt, .. }] => *attempt,
        _ => panic!("expected one unhide effect"),
    };
    screen.update_ops(HiddenOpsEvent::EngineReply(MutateReply::Failed {
        attempt,
        reason: ente_sync::MutateFailure::Transient,
    }));
    assert!(matches!(screen.ops, HiddenOpsState::Failed { .. }));
    let fx = screen.update_ops(HiddenOpsEvent::RetryRequested);
    assert!(matches!(
        fx.as_slice(),
        [HiddenOpsEffect::UnhideFiles { attempt: retry, collection: 21, .. }] if *retry == attempt + 1
    ));
}

// The password dialog keeps its own secure state; the gate machine owns attempts and the
// five-minute window (`machine_tests`). These pin the view contract only.

fn prompting() -> (HiddenScreen, u64) {
    let mut screen = HiddenScreen::new(USER_ID);
    let fx = screen.update_gate(HiddenGateEvent::EnterRequested {
        now_micros: 10_000,
        already_inside: false,
    });
    let attempt = match (fx.as_slice(), &screen.gate) {
        ([HiddenGateEffect::RequestReauth { attempt }], HiddenGateState::Prompting { .. }) => *attempt,
        other => panic!("expected the gate to open its prompt, got {other:?}"),
    };
    (screen, attempt)
}

#[test]
fn password_submit_verifies_and_keeps_the_text_for_correction() {
    let (mut screen, attempt) = prompting();
    screen.password.set_password("correct horse");
    screen.submit_password();
    let (verified, password) = match screen.outbox_password.as_slice() {
        [crate::machine::HiddenPasswordEffect::VerifyPassword { attempt, password }] => (*attempt, password.clone()),
        other => panic!("expected one VerifyPassword, got {other:?}"),
    };
    assert_eq!(verified, attempt);
    assert_eq!(password.as_str(), "correct horse");
    assert!(!format!("{:?}", screen.outbox_password).contains("correct horse"));
    assert_eq!(screen.password.phase(), HiddenPasswordPhase::Verifying);
    assert_eq!(
        screen.password.edit.text, "correct horse",
        "the typed value stays for correction"
    );
    // Verifying disables the field and both buttons: these events are inert.
    screen.submit_password();
    screen.push_password(HiddenPasswordEvent::ToggleShown);
    screen.push_password(HiddenPasswordEvent::Edited);
    assert_eq!(screen.outbox_password.len(), 1);
    assert_eq!(screen.password.shown(), HiddenPasswordShown::Hidden);
    assert_eq!(screen.password.hint(), HiddenPasswordHint::None);
}

#[test]
fn an_empty_password_submit_shows_required_and_sends_nothing() {
    let (mut screen, _) = prompting();
    screen.submit_password();
    assert!(screen.outbox_password.is_empty());
    assert_eq!(screen.password.hint(), HiddenPasswordHint::Required);
    screen.push_password(HiddenPasswordEvent::Edited);
    assert_eq!(screen.password.hint(), HiddenPasswordHint::None);
}

#[test]
fn a_failed_answer_keeps_the_text_under_incorrect_password() {
    let (mut screen, attempt) = prompting();
    screen.password.set_password("wrong");
    screen.submit_password();
    let fx = screen.update_gate(HiddenGateEvent::ReauthAnswered {
        attempt,
        ok: false,
        now_micros: 10_001,
    });
    assert!(fx.is_empty(), "a failed answer never enters Hidden");
    assert!(matches!(screen.gate, HiddenGateState::Prompting { .. }));
    assert_eq!(screen.password.hint(), HiddenPasswordHint::Incorrect);
    assert_eq!(screen.password.phase(), HiddenPasswordPhase::Editing);
    assert_eq!(screen.password.edit.text, "wrong", "official keeps the form value");
}

#[test]
fn a_successful_answer_clears_the_text_and_hides_the_value() {
    let (mut screen, attempt) = prompting();
    screen.push_password(HiddenPasswordEvent::ToggleShown);
    screen.password.set_password("right");
    screen.submit_password();
    let fx = screen.update_gate(HiddenGateEvent::ReauthAnswered {
        attempt,
        ok: true,
        now_micros: 10_002,
    });
    assert_eq!(fx, vec![HiddenGateEffect::EnterHidden]);
    assert!(matches!(screen.gate, HiddenGateState::Unlocked { .. }));
    assert_eq!(screen.password.hint(), HiddenPasswordHint::None);
    assert_eq!(screen.password.phase(), HiddenPasswordPhase::Editing);
    assert!(screen.password.edit.text.is_empty());
    assert_eq!(screen.password.shown(), HiddenPasswordShown::Hidden);
}

#[test]
fn a_new_prompt_opens_hidden_and_empty_after_a_revealed_success() {
    let (mut screen, attempt) = prompting();
    screen.push_password(HiddenPasswordEvent::ToggleShown);
    assert_eq!(screen.password.shown(), HiddenPasswordShown::Shown);
    screen.password.set_password("right");
    screen.submit_password();
    screen.update_gate(HiddenGateEvent::ReauthAnswered {
        attempt,
        ok: true,
        now_micros: 10_002,
    });
    assert_eq!(screen.password.shown(), HiddenPasswordShown::Hidden);

    // Re-entry after the five-minute window opens a fresh prompt, not the old dialog state.
    let fx = screen.update_gate(HiddenGateEvent::EnterRequested {
        now_micros: 10_002 + AUTH_WINDOW_MICROS + 1,
        already_inside: false,
    });
    assert!(matches!(fx.as_slice(), [HiddenGateEffect::RequestReauth { .. }]));
    assert_eq!(screen.password.shown(), HiddenPasswordShown::Hidden);
    assert_eq!(screen.password.phase(), HiddenPasswordPhase::Editing);
    assert_eq!(screen.password.hint(), HiddenPasswordHint::None);
    assert!(screen.password.edit.text.is_empty(), "a new prompt starts empty");
}

#[test]
fn dismissing_the_dialog_locks_without_an_answer() {
    let (mut screen, _) = prompting();
    screen.password.set_password("typed but abandoned");
    screen.dismiss_reauth();
    assert!(matches!(screen.gate, HiddenGateState::Locked { .. }));
    assert_eq!(screen.password.hint(), HiddenPasswordHint::None);
    assert!(screen.outbox_password.is_empty(), "no verification was sent");
}

#[test]
fn stale_dialog_answers_do_not_touch_the_current_prompt() {
    let (mut screen, attempt) = prompting();
    screen.password.set_password("typing");
    screen.update_gate(HiddenGateEvent::ReauthAnswered {
        attempt: attempt + 1,
        ok: false,
        now_micros: 10_003,
    });
    assert_eq!(screen.password.hint(), HiddenPasswordHint::None);
    assert_eq!(screen.password.phase(), HiddenPasswordPhase::Editing);
    assert_eq!(screen.password.edit.text, "typing", "the live dialog keeps its buffer");
}

#[test]
fn selection_cannot_change_while_an_unhide_is_pending() {
    let mut screen = fixture::hidden_scene("hidden-pending");
    let before = screen.selection.clone();
    let second = screen.body.items().iter().find(|item| item.file.id == 2).cloned();
    assert!(second.is_some(), "fixture has a second tile");
    if let Some(second) = second {
        screen.toggle_selection(&second);
    }
    assert_eq!(screen.selection, before, "the request already carries the old set");
}

#[test]
fn a_same_length_refresh_invalidates_mounted_rows() {
    let mut screen = ready();
    let before = screen.rows_version;
    screen.set_body(HiddenBody::Overview {
        items: vec![item(1, DEFAULT_HIDDEN), item(3, DEFAULT_HIDDEN)],
        total: 2,
        albums: Vec::new(),
    });
    assert_eq!(screen.rows_version, before + 1);
}

#[test]
fn stale_dialog_answers_are_ignored_by_the_gate() {
    let (mut screen, attempt) = prompting();
    let fx = screen.update_gate(HiddenGateEvent::ReauthAnswered {
        attempt: attempt + 1,
        ok: true,
        now_micros: 10_003,
    });
    assert!(fx.is_empty());
    assert!(matches!(screen.gate, HiddenGateState::Prompting { .. }));
}

#[test]
fn password_reveal_is_an_explicit_enum() {
    let mut screen = HiddenScreen::new(USER_ID);
    assert_eq!(screen.password.shown(), HiddenPasswordShown::Hidden);
    screen.push_password(HiddenPasswordEvent::ToggleShown);
    assert_eq!(screen.password.shown(), HiddenPasswordShown::Shown);
    screen.push_password(HiddenPasswordEvent::ToggleShown);
    assert_eq!(screen.password.shown(), HiddenPasswordShown::Hidden);
}

#[test]
fn the_loading_and_empty_bodies_render_no_items() {
    let mut screen = HiddenScreen::new(USER_ID);
    assert!(screen.body.is_loading());
    assert_eq!(screen.body.total(), 0);
    screen.set_body(HiddenBody::Failed {
        message: "Couldn't load Hidden.",
    });
    assert_eq!(screen.error(), Some("Couldn't load Hidden."));
    assert_eq!(screen.body.items().len(), 0);
}

// ---------------------------------------------------------------------------
// PNG dump harness: one headless `--snap` run per scene for manual review.
// Ignored by default; run with
// `cargo test -p ente-feature-hidden -- --ignored dump_scene_pngs`.
// ---------------------------------------------------------------------------

static NEXT_DUMP: std::sync::Mutex<Option<&'static str>> = std::sync::Mutex::new(None);

struct DumpHarness {
    screen: HiddenScreen,
}

fn dump_init() -> DumpHarness {
    let name = NEXT_DUMP
        .lock()
        .ok()
        .and_then(|mut slot| slot.take())
        .unwrap_or("hidden");
    DumpHarness {
        screen: fixture::hidden_scene(name),
    }
}

fn dump_view(h: &DumpHarness, cx: &mut rune::Cx<DumpHarness>) -> rune::El {
    let p = ente_ui::tokens::Palette::for_dark(cx.system_dark());
    crate::view::hidden_view(
        &h.screen,
        &p,
        |h: &DumpHarness| &h.screen,
        |h: &mut DumpHarness| &mut h.screen,
    )
}

#[test]
#[ignore = "renders hidden scene PNGs under /tmp/ente-hidden-scenes for manual review"]
fn dump_scene_pngs() {
    let dir = std::path::PathBuf::from("/tmp/ente-hidden-scenes");
    let _ = std::fs::create_dir_all(&dir);
    for &name in fixture::SCENES {
        if let Ok(mut slot) = NEXT_DUMP.lock() {
            *slot = Some(name);
        }
        let spec = rune::AppSpec::new("Hidden scenes", ente_ui::tokens::space::WINDOW, dump_init, dump_view);
        let out = dir.join(format!("{name}.png"));
        rune::tooling::headless(
            rune::App::new(spec),
            rune::tooling::Args::parse_from(vec![
                "dump".to_owned(),
                "--snap".to_owned(),
                out.to_string_lossy().into_owned(),
            ]),
        );
        assert!(out.exists(), "snap wrote {out:?}");
    }
    for name in ["hidden", "hidden-album", "hidden-password"] {
        if let Ok(mut slot) = NEXT_DUMP.lock() {
            *slot = Some(name);
        }
        let spec = rune::AppSpec::new("Hidden scenes", ente_ui::tokens::space::WINDOW, dump_init, dump_view);
        let out = dir.join(format!("{name}-light.png"));
        rune::tooling::headless(
            rune::App::new(spec),
            rune::tooling::Args::parse_from(vec![
                "dump".to_owned(),
                "--snap".to_owned(),
                out.to_string_lossy().into_owned(),
                "--theme".to_owned(),
                "light".to_owned(),
            ]),
        );
        assert!(out.exists(), "snap wrote {out:?}");
    }
}

impl ente_ui::GridThumbnails for DumpHarness {
    fn show_tiles(&mut self, _: Vec<i64>, _: f32, _: f32) -> bool {
        false
    }
    fn tile_pixels(&self, id: i64) -> Option<&rune::Pixels> {
        self.screen.thumb(id)
    }
}
