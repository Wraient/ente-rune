//! Hidden view behaviour: the real [`crate::view`] steps over small fixture pages.
//! These pin user-visible outcomes (filtering, paging, selection membership, secure submit),
//! not builder wiring.

#![forbid(unsafe_code)]

use ente_store::File as StoreFile;
use ente_sync::{AlbumSort, AlbumSummary, CollectionKind, MutateReply, Share, SourcedFile};

use crate::fixture::{self, USER_ID};
use crate::machine::{
    HiddenContent, HiddenGateEffect, HiddenGateEvent, HiddenGateState, HiddenItem, HiddenOpsEffect, HiddenOpsEvent,
    HiddenOpsState, HiddenPasswordEvent, HiddenPasswordHint, HiddenPasswordState, HiddenViewEffect, HiddenViewEvent,
    PageState,
};
use crate::screen::HiddenScreen;
use crate::step::{step_hidden_password, step_hidden_view};
use crate::view::hidden_view;

const DEFAULT_HIDDEN: i64 = 2;
const ALBUM: i64 = 31;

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

fn albums() -> Vec<AlbumSummary> {
    vec![
        summary(DEFAULT_HIDDEN, CollectionKind::Hidden, "Hidden"),
        summary(ALBUM, CollectionKind::Album, "Travel"),
        summary(32, CollectionKind::Album, "Family"),
    ]
}

fn load_event(attempt: u64) -> HiddenViewEvent {
    HiddenViewEvent::Loaded {
        attempt,
        albums: albums(),
        items: vec![item(1, DEFAULT_HIDDEN), item(2, DEFAULT_HIDDEN)],
        total: 2,
        next_offset: None,
    }
}

fn ready() -> HiddenScreen {
    let mut screen = HiddenScreen::new(USER_ID);
    screen.resized(1170.0);
    let fx = screen.update_view(HiddenViewEvent::LoadRequested);
    let attempt = match fx.as_slice() {
        [HiddenViewEffect::LoadHiddenPage { attempt, offset: 0 }] => *attempt,
        other => panic!("expected one overview load, got {other:?}"),
    };
    screen.update_view(load_event(attempt));
    screen
}

fn attempt_of(fx: &[HiddenViewEffect]) -> u64 {
    match fx {
        [HiddenViewEffect::LoadHiddenPage { attempt, .. }] | [HiddenViewEffect::LoadAlbumPage { attempt, .. }] => {
            *attempt
        }
        other => panic!("expected one load effect, got {other:?}"),
    }
}

#[test]
fn overview_load_filters_the_default_hidden_summary_from_the_cards() {
    let screen = ready();
    let HiddenContent::Overview { state } = &screen.view.content else {
        panic!("expected the overview");
    };
    let PageState::Ready { data } = state else {
        panic!("expected a ready overview");
    };
    assert_eq!(data.page.items.len(), 2);
    assert_eq!(data.albums.len(), 2, "CollectionKind::Hidden is not a card");
    assert!(data.albums.iter().all(|album| album.id != DEFAULT_HIDDEN));
    assert_eq!(data.albums[0].name, "Travel");
    assert_eq!(screen.view.content.albums().len(), 2);
}

#[test]
fn stale_and_foreign_page_answers_change_nothing() {
    let mut screen = ready();
    let before = screen.view.clone();
    screen.update_view(HiddenViewEvent::Loaded {
        attempt: 99,
        albums: vec![summary(77, CollectionKind::Album, "Stale")],
        items: vec![item(9, DEFAULT_HIDDEN)],
        total: 1,
        next_offset: None,
    });
    assert_eq!(screen.view, before);
    screen.update_view(HiddenViewEvent::Failed { attempt: 99 });
    assert_eq!(screen.view, before);
}

#[test]
fn load_more_requests_the_continuation_with_a_fresh_attempt() {
    let mut screen = ready();
    let fx = screen.update_view(HiddenViewEvent::LoadMoreRequested);
    assert!(fx.is_empty(), "no continuation is stored on the ready page");
    let HiddenContent::Overview { state } = &screen.view.content else {
        panic!("expected the overview");
    };
    assert!(matches!(state, PageState::Ready { .. }));

    // Re-load with a continuation and scroll to the end.
    let fx = screen.update_view(HiddenViewEvent::LoadRequested);
    let attempt = attempt_of(&fx);
    screen.update_view(HiddenViewEvent::Loaded {
        attempt,
        albums: albums(),
        items: vec![item(1, DEFAULT_HIDDEN)],
        total: 30,
        next_offset: Some(1),
    });
    let fx = screen.update_view(HiddenViewEvent::LoadMoreRequested);
    let (attempt, offset) = match fx.as_slice() {
        [HiddenViewEffect::LoadHiddenPage { attempt, offset }] => (*attempt, *offset),
        other => panic!("expected one continuation load, got {other:?}"),
    };
    assert_eq!(offset, 1);
    assert!(matches!(
        screen.view.content,
        HiddenContent::Overview {
            state: PageState::LoadingMore { .. }
        }
    ));
    // The continuation appends to the shown page once its answer lands.
    screen.update_view(HiddenViewEvent::Loaded {
        attempt,
        albums: albums(),
        items: vec![item(1, DEFAULT_HIDDEN), item(2, DEFAULT_HIDDEN)],
        total: 30,
        next_offset: Some(2),
    });
    let HiddenContent::Overview {
        state: PageState::Ready { data },
    } = &screen.view.content
    else {
        panic!("expected the merged ready page");
    };
    assert_eq!(data.page.items.len(), 2);
    assert_eq!(data.page.next_offset, Some(2));
}

#[test]
fn a_failed_continuation_keeps_the_loaded_grid_and_retries_it() {
    let mut screen = ready();
    let fx = screen.update_view(HiddenViewEvent::LoadRequested);
    let attempt = attempt_of(&fx);
    screen.update_view(HiddenViewEvent::Loaded {
        attempt,
        albums: albums(),
        items: vec![item(1, DEFAULT_HIDDEN)],
        total: 30,
        next_offset: Some(1),
    });
    let fx = screen.update_view(HiddenViewEvent::LoadMoreRequested);
    let attempt = attempt_of(&fx);
    screen.update_view(HiddenViewEvent::Failed { attempt });
    assert!(matches!(
        screen.view.content,
        HiddenContent::Overview {
            state: PageState::FailedMore { .. }
        }
    ));
    assert_eq!(screen.view.content.items().len(), 1, "shown grid survives");
    let fx = screen.update_view(HiddenViewEvent::RetryRequested);
    assert_eq!(
        fx,
        vec![HiddenViewEffect::LoadHiddenPage {
            attempt: attempt + 1,
            offset: 1
        }]
    );
}

#[test]
fn opening_an_album_loads_album_files_and_back_restores_the_overview() {
    let mut screen = ready();
    let fx = screen.update_view(HiddenViewEvent::OpenAlbum { id: ALBUM });
    let (attempt, collection, offset) = match fx.as_slice() {
        [
            HiddenViewEffect::LoadAlbumPage {
                attempt,
                collection,
                offset,
            },
        ] => (*attempt, *collection, *offset),
        other => panic!("expected one album-files load, got {other:?}"),
    };
    assert_eq!((collection, offset), (ALBUM, 0));
    assert_eq!(screen.view.content.open_album().map(|album| album.id), Some(ALBUM));
    assert!(matches!(
        screen.view.content,
        HiddenContent::Album {
            state: PageState::Loading { .. },
            ..
        }
    ));
    screen.update_view(HiddenViewEvent::AlbumLoaded {
        attempt,
        items: vec![item(7, ALBUM), item(8, ALBUM)],
        total: 2,
        next_offset: None,
    });
    assert_eq!(screen.view.content.items().len(), 2);
    assert!(
        screen
            .view
            .content
            .items()
            .iter()
            .all(|item| item.collection_id == ALBUM)
    );

    screen.update_view(HiddenViewEvent::BackRequested);
    assert_eq!(screen.view.content.open_album(), None);
    assert_eq!(screen.view.content.items().len(), 2, "overview restored");
    assert_eq!(screen.view.content.albums().len(), 2);
}

#[test]
fn opening_a_missing_or_stale_card_does_nothing() {
    let mut screen = ready();
    let before = screen.view.clone();
    let fx = screen.update_view(HiddenViewEvent::OpenAlbum { id: 404 });
    assert!(fx.is_empty());
    assert_eq!(screen.view, before);
    let fx = screen.update_view(HiddenViewEvent::OpenAlbum { id: DEFAULT_HIDDEN });
    assert!(fx.is_empty(), "the default-hidden summary is not a card");
    assert_eq!(screen.view, before);
}

#[test]
fn album_load_more_queries_the_open_album() {
    let mut screen = ready();
    let fx = screen.update_view(HiddenViewEvent::OpenAlbum { id: ALBUM });
    let attempt = attempt_of(&fx);
    screen.update_view(HiddenViewEvent::AlbumLoaded {
        attempt,
        items: vec![item(7, ALBUM)],
        total: 20,
        next_offset: Some(1),
    });
    let fx = screen.update_view(HiddenViewEvent::AlbumLoadMoreRequested);
    let (attempt, offset) = match fx.as_slice() {
        [
            HiddenViewEffect::LoadAlbumPage {
                attempt,
                collection: ALBUM,
                offset,
            },
        ] => (*attempt, *offset),
        other => panic!("expected one album continuation, got {other:?}"),
    };
    assert_eq!(offset, 1);
    screen.update_view(HiddenViewEvent::AlbumLoaded {
        attempt,
        items: vec![item(7, ALBUM), item(8, ALBUM)],
        total: 20,
        next_offset: None,
    });
    assert_eq!(screen.view.content.items().len(), 2);
}

#[test]
fn unhide_carries_each_selected_membership_and_opens_the_selector() {
    let mut screen = ready();
    let selected = item(1, DEFAULT_HIDDEN);
    screen.toggle_selection(&selected);
    screen.request_unhide();
    assert!(matches!(screen.ops, HiddenOpsState::ChoosingDestination { .. }));
    let selector = match screen.ops {
        HiddenOpsState::ChoosingDestination { selector, .. } => selector,
        _ => panic!("expected the selector"),
    };
    // A cancelled selector cannot deliver into this one.
    screen.choose_destination(selector + 1, 21);
    assert!(screen.outbox_ops.is_empty());
    screen.choose_destination(selector, 22);
    let effect = match screen.outbox_ops.as_slice() {
        [
            HiddenOpsEffect::UnhideFiles {
                attempt,
                collection,
                files,
            },
        ] => (*attempt, *collection, files.clone()),
        other => panic!("expected one unhide effect, got {other:?}"),
    };
    assert_eq!(effect.1, 22);
    assert_eq!(
        effect.2,
        vec![SourcedFile {
            id: 1,
            collection: DEFAULT_HIDDEN
        }]
    );
    assert!(matches!(screen.ops, HiddenOpsState::Pending { .. }));
    // Success clears the selection through the same screen event path.
    screen.update_ops(HiddenOpsEvent::EngineReply(MutateReply::FilesUnhidden {
        attempt: effect.0,
        collection: 22,
    }));
    assert!(matches!(screen.ops, HiddenOpsState::Idle { .. }));
    assert!(screen.selection.is_empty());
}

#[test]
fn hidden_mode_selection_survives_a_cancelled_unhide() {
    let mut screen = ready();
    screen.toggle_selection(&item(1, DEFAULT_HIDDEN));
    screen.request_unhide();
    let selector = match screen.ops {
        HiddenOpsState::ChoosingDestination { selector, .. } => selector,
        _ => panic!("expected the selector"),
    };
    screen.push_ops(HiddenOpsEvent::DestinationCancelled { selector });
    assert!(matches!(screen.ops, HiddenOpsState::Idle { .. }));
    assert_eq!(screen.selection.len(), 1, "Cancel keeps the selection");
}

#[test]
fn switching_views_drops_the_previous_lists_selection() {
    let mut screen = ready();
    screen.toggle_selection(&item(1, DEFAULT_HIDDEN));
    let fx = screen.update_view(HiddenViewEvent::OpenAlbum { id: ALBUM });
    assert!(screen.selection.is_empty(), "no cross-list unhide");
    let attempt = attempt_of(&fx);
    screen.update_view(HiddenViewEvent::AlbumLoaded {
        attempt,
        items: vec![item(7, ALBUM)],
        total: 1,
        next_offset: None,
    });
    screen.toggle_selection(&item(7, ALBUM));
    screen.update_view(HiddenViewEvent::BackRequested);
    assert!(screen.selection.is_empty());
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
fn password_submit_moves_the_secure_buffer_into_verify_password() {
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
    // The buffer moved out; a second submit cannot replay it.
    screen.submit_password();
    assert_eq!(screen.password.hint(), HiddenPasswordHint::Required);
    assert_eq!(screen.outbox_password.len(), 1);
}

#[test]
fn an_empty_password_submit_shows_required_and_sends_nothing() {
    let (mut screen, _) = prompting();
    screen.submit_password();
    assert!(screen.outbox_password.is_empty());
    assert_eq!(screen.password.hint(), HiddenPasswordHint::Required);
    // The next keystroke dismisses the hint, like formik's next `setFieldValue`.
    screen.push_password(HiddenPasswordEvent::Edited);
    assert_eq!(screen.password.hint(), HiddenPasswordHint::None);
}

#[test]
fn a_failed_answer_keeps_the_prompt_open_with_incorrect_password() {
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
}

#[test]
fn a_successful_answer_opens_the_section_and_clears_the_dialog() {
    let (mut screen, attempt) = prompting();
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
fn password_steps_are_exhaustive_and_reveal_only_by_an_enum() {
    let mut state = HiddenPasswordState::default();
    let fx = step_hidden_password(&mut state, HiddenPasswordEvent::ToggleShown);
    assert!(fx.is_empty());
    assert_eq!(state.shown(), crate::machine::HiddenPasswordShown::Shown);
    let fx = step_hidden_password(&mut state, HiddenPasswordEvent::Dismissed);
    assert!(fx.is_empty());
    assert_eq!(state.shown(), crate::machine::HiddenPasswordShown::Hidden);
    assert_eq!(state.hint(), HiddenPasswordHint::None);
}

#[test]
fn the_view_step_is_reachable_without_a_screen() {
    let mut state = crate::machine::HiddenViewState::default();
    let fx = step_hidden_view(&mut state, HiddenViewEvent::LoadRequested);
    assert_eq!(fx.len(), 1);
    let attempt = attempt_of(&fx);
    let fx = step_hidden_view(&mut state, load_event(attempt));
    assert!(fx.is_empty());
    assert_eq!(state.content.albums().len(), 2);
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
    hidden_view(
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
