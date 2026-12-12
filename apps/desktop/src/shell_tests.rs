//! Shell unit tests: rail switching, gallery layout/settle, scenes and midnight labels.
//!
//! Split from `lib.rs` to keep the shell under the 800-line file cap.
use super::*;
use rune::Env;

pub(crate) fn runtime() -> rune::Runtime<State> {
    ente_ui::fonts::register();
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = configure_app(
        App::new(spec()).init(|| {
            let mut state = State::new(
                Gallery::fixture(300).with_manual_decoder(),
                Report::Off,
                MidnightState::Fixed,
                Arc::new(|| jiff::Timestamp::UNIX_EPOCH),
                EngineConfig::Fixture,
            );
            state.auth = LoginView::new(AuthState::SignedIn(SignedInSession {
                user_id: 7,
                resumed: true,
                storage: None,
            }));
            state
        }),
        Duration::from_secs(30),
    )
    .headless_runtime(space::WINDOW, env);
    rt.frame(0.0);
    rt
}

#[test]
fn pressing_a_rail_button_switches_section() {
    let mut rt = runtime();
    assert_eq!(rt.state.section, Section::Photos);
    let (x, y) = rt.find("rail-albums").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.section, Section::Albums);
}

#[test]
fn albums_rail_entry_shows_the_fixture_overview() {
    let mut rt = runtime();
    let (x, y) = rt.find("rail-albums").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.section, Section::Albums);
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.find(ente_feature_albums::view::VIEWPORT).is_some());
    let texts: Vec<String> = rt.elements().into_iter().filter_map(|element| element.text).collect();
    assert!(texts.iter().any(|text| text == "10 albums"), "{texts:?}");
    assert!(texts.iter().any(|text| text == "Favorites"), "{texts:?}");
}

#[test]
fn production_albums_shows_the_overview_fed_by_the_query() {
    // Production (no fixture albums) now mounts the real overview. The paged loader answers
    // one machine attempt with one `AlbumsLoaded`; this feeds that same terminal event and
    // checks the real grid appears instead of the placeholder #129 pinned while it was
    // unwired. The loader itself is covered by `loader_tests`; the engine path by
    // `services_tests`.
    let mut rt = runtime();
    rt.update(|s, _| {
        s.engine_config = EngineConfig::Standard;
        s.albums = Albums::loading();
        s.section = Section::Albums;
    });
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    assert!(
        rt.find("placeholder").is_none(),
        "no placeholder once the query is wired"
    );
    assert!(
        rt.find("albums-skeleton").is_some(),
        "the first load shows its skeleton"
    );

    rt.update(|s, _| {
        s.albums.handle(
            ente_feature_albums::machine::AlbumsEvent::AlbumsLoaded {
                attempt: 0,
                albums: ente_feature_albums::fixture::mixed(),
            },
            None,
        );
    });
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    assert!(
        rt.find(ente_feature_albums::view::VIEWPORT).is_some(),
        "the loaded overview mounts its grid"
    );
    let texts: Vec<String> = rt.elements().into_iter().filter_map(|element| element.text).collect();
    assert!(texts.iter().any(|text| text == "10 albums"), "{texts:?}");
    assert!(texts.iter().any(|text| text == "Favorites"), "{texts:?}");
    assert!(
        rt.find("albums-skeleton").is_none(),
        "the shown list replaces the skeleton"
    );
}

/// Deterministic fixture settle: runs virtual frames and drains the manual decode executor
/// synchronously after each frame until layout, decodes, animations and backoff wakes are idle.
pub(crate) fn settle_gallery(rt: &mut rune::Runtime<State>) {
    const BUDGET: u32 = 500;
    for _ in 0..BUDGET {
        rt.frame(1.0 / 60.0);
        if rt.state.gallery.drive_decodes() > 0 {
            continue;
        }
        if rt.state.gallery.settled() && !rt.animating && rt.state.gallery.model.tiles.next_wake().is_none() {
            return;
        }
    }
    panic!("gallery did not settle within {BUDGET} frames");
}

#[test]
fn the_fixture_gallery_lays_out_at_the_measured_tile_size_and_loads_its_thumbnails() {
    let mut rt = runtime();
    settle_gallery(&mut rt);
    let stats = rt.state.gallery.stats();
    assert!(rt.state.gallery.settled(), "{stats:?}");
    assert_eq!(stats.items, 300);
    assert!(
        stats.tiles_ready > 10 && stats.painted as usize >= stats.tiles_ready,
        "{stats:?}"
    );
    let ente_feature_gallery::machine::LayoutState::Measured(l) = &rt.state.gallery.model.layout else {
        panic!("viewport never measured");
    };
    // 1170×710: list 1063 wide → five 199.8 pt columns (docs/reference/web-ui README).
    assert_eq!(l.grid.columns, 5);
    assert!((l.grid.tile - 199.8).abs() < 0.01, "{}", l.grid.tile);
}

#[test]
fn headless_scene_without_fixture_uses_empty_fixture_instead_of_engine() {
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = app(&Options {
        rune: vec!["--scene".into(), "gallery".into(), "--snap".into(), "out.png".into()],
        ..Options::default()
    })
    .headless_runtime(space::WINDOW, env);
    let fixture_day = rt.state.gallery.model.calendar.today();
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.gallery.model.calendar.today(), fixture_day);
    assert_eq!(
        rt.state.gallery.model.source(),
        ente_feature_gallery::machine::Source::Fixture
    );
    assert!(rt.state.gallery.model.items.is_empty());
    assert!(rt.state.gallery.settled());
}

#[test]
fn app_with_fixture_wires_the_production_fixture_path() {
    // Covers the `Options { fixture: Some(n) }` -> `Gallery::fixture(n)` wiring in `app()`
    // that `runtime()` bypasses with its hand-built manual-decoder gallery. Asserts wiring
    // only: decodes run on the production background pool here, so nothing settles.
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = app(&Options {
        fixture: Some(300),
        ..Options::default()
    })
    .headless_runtime(space::WINDOW, env);
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.gallery.model.source(),
        ente_feature_gallery::machine::Source::Fixture
    );
    assert_eq!(rt.state.gallery.model.items.len(), 300);
    assert_eq!(rt.state.gallery.screen(), ente_feature_gallery::Screen::Grid);
}

#[test]
fn gallery_degraded_scene_without_fixture_shows_degraded_warning() {
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = app(&Options {
        rune: vec![
            "--scene".into(),
            "gallery-degraded".into(),
            "--snap".into(),
            "out.png".into(),
        ],
        ..Options::default()
    })
    .headless_runtime(space::WINDOW, env);
    let (_, apply_scene) = spec()
        .scenes
        .iter()
        .find(|(name, _)| *name == "gallery-degraded")
        .expect("gallery-degraded scene");
    apply_scene(&mut rt.state);
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.gallery.model.items.len(), 30);
    assert!(matches!(
        rt.state.gallery.screen(),
        ente_feature_gallery::Screen::Degraded(_)
    ));
    assert!(rt.find("gallery-sync-error").is_some());
    assert!(rt.find("gallery-sync-retry").is_some());
    assert!(rt.find(ente_feature_gallery::view::VIEWPORT).is_some());
}

#[test]
fn escape_without_focus_on_email_code_returns_to_email() {
    // `Esc` on an unfocused auth screen must still trigger `Back`: the
    // card's `on_key_preview` only runs while a descendant has focus, and
    // the `EmailCode` placeholder has no focusable control.
    use ente_feature_auth::{AuthState, FlowPurpose, ResendPhase};
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = app(&Options {
        rune: vec![
            "--scene".into(),
            "auth-booting".into(),
            "--snap".into(),
            "out.png".into(),
        ],
        ..Options::default()
    })
    .headless_runtime(space::WINDOW, env);
    rt.state.auth = LoginView::new(AuthState::EmailCode {
        email: "user@example.com".into(),
        purpose: FlowPurpose::Login,
        resend: ResendPhase::Ready,
        wrong: 0,
    });
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    rt.key(rune::KeyEvent {
        key: rune::Key::Escape,
        mods: rune::Mods::default(),
    });
    rt.frame(1.0 / 60.0);
    match rt.state.auth.auth() {
        AuthState::Email(field) => assert_eq!(field.text, "user@example.com"),
        other => panic!("Escape on EmailCode must return to Email, got {other:?}"),
    }
}

#[test]
fn auth_booting_shows_splash_without_card() {
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = app(&Options {
        rune: vec![
            "--scene".into(),
            "auth-booting".into(),
            "--snap".into(),
            "out.png".into(),
        ],
        ..Options::default()
    })
    .headless_runtime(space::WINDOW, env);
    let (_, apply_scene) = spec()
        .scenes
        .iter()
        .find(|(name, _)| *name == "auth-booting")
        .expect("auth-booting scene");
    apply_scene(&mut rt.state);
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    // Anti-flash: the splash is the page, never the card (`docs/design/auth.md` §2).
    assert!(rt.find("auth-splash").is_some());
    assert!(rt.find("auth-card").is_none());
}

#[test]
fn auth_root_is_ready_without_a_gallery_layout() {
    // A nonempty fixture never measures a timeline layout under the auth tree,
    // so readiness must not wait for it (local CodeRabbit pre-pr finding).
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = app(&Options {
        fixture: Some(300),
        rune: vec![
            "--scene".into(),
            "auth-booting".into(),
            "--snap".into(),
            "out.png".into(),
        ],
        ..Options::default()
    })
    .headless_runtime(space::WINDOW, env);
    let (_, apply_scene) = spec()
        .scenes
        .iter()
        .find(|(name, _)| *name == "auth-booting")
        .expect("auth-booting scene");
    apply_scene(&mut rt.state);
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.gallery.settled(), "the auth tree builds no gallery layout");
    assert!(ready(&rt.state));
}

#[test]
fn today_and_yesterday_labels_refresh_after_local_midnight_without_polling() {
    use ente_feature_gallery::Item;
    use jiff::civil::date;
    use jiff::tz::TimeZone;
    use std::sync::Mutex;

    let start: jiff::Timestamp = "2026-12-01T23:59:55Z".parse().unwrap();
    let clock = Arc::new(Mutex::new(start));
    let now: Now = {
        let clock = clock.clone();
        Arc::new(move || *clock.lock().unwrap())
    };
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = configure_app(
        App::new(spec()).init(move || {
            let mut gallery = Gallery::fixture(0).with_manual_decoder();
            gallery.model.calendar = Calendar::new(TimeZone::UTC, start);
            gallery.model.items = vec![
                Item {
                    owner_id: 0,
                    id: 3,
                    creation_time: 3,
                    day: date(2026, 12, 2),
                    kind: ente_feature_gallery::FileKind::Image,
                },
                Item {
                    owner_id: 0,
                    id: 2,
                    creation_time: 2,
                    day: date(2026, 12, 1),
                    kind: ente_feature_gallery::FileKind::Image,
                },
                Item {
                    owner_id: 0,
                    id: 1,
                    creation_time: 1,
                    day: date(2026, 11, 30),
                    kind: ente_feature_gallery::FileKind::Image,
                },
            ];
            let mut state = State::new(gallery, Report::Off, MidnightState::Unarmed, now, EngineConfig::Fixture);
            state.auth = LoginView::new(AuthState::SignedIn(SignedInSession {
                user_id: 7,
                resumed: true,
                storage: None,
            }));
            state
        }),
        Duration::from_secs(30),
    )
    .headless_runtime(space::WINDOW, env);

    // The fake wall advances in lockstep with virtual frames: midnight_step
    // compares wall elapsed against logical elapsed, so a frozen wall would
    // read as a backward correction on every frame and re-arm spuriously.
    // The empty fixture settles on the first frame (no thumbnails to wait
    // for), so a fixed small frame count is deterministic here.
    let mut elapsed = 0.0;
    let mut tick = |rt: &mut rune::Runtime<State>, dt: f64| {
        elapsed += dt;
        *clock.lock().unwrap() = start + Duration::from_secs_f64(elapsed);
        rt.frame(dt);
    };
    for _ in 0..5 {
        tick(&mut rt, 1.0 / 60.0);
    }
    let texts =
        |rt: &rune::Runtime<State>| -> Vec<String> { rt.elements().into_iter().filter_map(|e| e.text).collect() };
    let before = texts(&rt);
    assert!(before.iter().any(|t| t == "Today"), "{before:?}");
    assert!(before.iter().any(|t| t == "Yesterday"), "{before:?}");
    assert!(before.iter().any(|t| t == "Wed, Dec 2"), "{before:?}");

    // The wake timer is armed for ~5 seconds (at local midnight); idle draws no frames.
    let due = rt.wake_deadline().expect("midnight wake armed");
    assert!(due > 4.5 && due < 5.5, "unexpected midnight wake deadline: {due}");

    // Advance time before midnight: labels stay unchanged and deadline stays armed.
    tick(&mut rt, 2.0);
    assert_eq!(rt.state.gallery.model.calendar.today(), date(2026, 12, 1));
    assert_eq!(rt.wake_deadline(), Some(due));

    // Cross midnight: the armed wake fires, refreshes the day, rebuilds headers, and re-arms ~24h.
    // The absolute set jumps the wall +3.9 s while the frame advances the
    // logical clock +4.0 s; the 0.1 s difference stays inside the jump
    // tolerance, so only the day change re-arms the timer (~24h).
    *clock.lock().unwrap() = "2026-12-02T00:00:01Z".parse().unwrap();
    rt.frame(4.0);
    assert_eq!(rt.state.gallery.model.calendar.today(), date(2026, 12, 2));
    let after = texts(&rt);
    assert!(after.iter().any(|t| t == "Today"), "{after:?}");
    assert!(after.iter().any(|t| t == "Yesterday"), "{after:?}");
    assert!(after.iter().any(|t| t == "Mon, Nov 30"), "{after:?}");
    assert!(!after.iter().any(|t| t == "Wed, Dec 2"), "{after:?}");

    let next_due = rt.wake_deadline().expect("next midnight wake armed");
    assert!(
        next_due > 86_000.0 && next_due < 86_500.0,
        "expected ~24h wake deadline, got {next_due}"
    );
}

#[test]
fn selection_bar_mutations_disable_while_the_gallery_op_is_pending() {
    let mut rt = runtime();
    settle_gallery(&mut rt);
    let first = rt.state.gallery.model.items[0].id;
    let (x, y) = rt.find(&format!("tile-select-{first}")).expect("tile checkbox");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.gallery.model.selection.contains(first));

    let focusable = |rt: &rune::Runtime<State>, key: &str| -> bool {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("{key} not mounted"))
            .focusable
    };
    let press = |rt: &mut rune::Runtime<State>, key: &str| {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("{key} not mounted"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
    };

    // Ready: Archive is reachable and a press stages its intent.
    assert!(focusable(&rt, "gallery-selection-archive"));
    press(&mut rt, "gallery-selection-archive");
    assert!(matches!(
        rt.state.gallery.take_selection_intents().as_slice(),
        [ente_feature_gallery::selection::SelectionEffect::Archive { .. }]
    ));

    // Pending: the one in-flight link would swallow another intent, so the bar
    // disables the mutation actions instead of leaving a dead press target.
    rt.update(|s, _| {
        s.gallery_ops = ente_feature_trash::FileOpsState::Pending {
            attempt: 1,
            op: ente_feature_trash::machine::PendingOp::SetFileVisibility {
                files: vec![first],
                visibility: ente_sync::LibraryVisibility::Archived,
            },
            next_attempt: 2,
        };
    });
    rt.frame(1.0 / 60.0);
    assert!(!focusable(&rt, "gallery-selection-archive"), "disabled while pending");
    assert!(!focusable(&rt, "gallery-selection-trash"), "disabled while pending");
    assert!(
        focusable(&rt, "gallery-selection-all"),
        "non-mutating controls stay usable"
    );
    press(&mut rt, "gallery-selection-archive");
    assert!(
        rt.state.gallery.take_selection_intents().is_empty(),
        "a second press is not dispatched"
    );
}

#[test]
fn section_grids_request_only_mounted_tiles_and_paint_after_decode() {
    use rune::render::{Gpu, OFFSCREEN_FORMAT, Offscreen, Renderer};
    let Some(gpu) = Gpu::test_headless() else { return };
    let (width, height) = (900, 540);
    let target = Offscreen::new(&gpu.device, width, height);
    for name in ["hidden", "trash", "archive"] {
        let mut rt = runtime();
        settle_gallery(&mut rt);
        let (_, apply) = trash_link::scenes()
            .into_iter()
            .chain(hidden_link::scenes())
            .find(|(scene, _)| *scene == name)
            .unwrap();
        rt.set_viewport((width as f32, height as f32), 1.0);
        rt.update(|s, _| apply(s));
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }
        let tiles = &rt.state.gallery.model.tiles;
        assert!(tiles.visible.contains(&1), "{name} must request the first file");
        for id in &tiles.window {
            assert!(
                rt.find(&format!("{name}-tile-{id}")).is_some(),
                "unmounted {name} file {id}"
            );
        }
        if name == "hidden" {
            assert!(!tiles.window.contains(&12), "the last row is below the viewport");
        }
        assert!(!wiring::section_settled(&rt.state));
        let ([x, y, w, _], _) = rt.presented(&format!("{name}-tile-1")).unwrap();
        let mut renderer = Renderer::new(&gpu.device, OFFSCREEN_FORMAT);
        let mut read = |rt: &mut rune::Runtime<State>| {
            renderer.render_runtime_to_offscreen(&gpu.device, &gpu.queue, &target, rt);
            let rgba = target.read(&gpu.device);
            let start = ((y as usize + 24) * width as usize + (x + w / 2.0) as usize) * 4;
            rgba[start..start + 64].to_vec()
        };
        let before = read(&mut rt);
        assert!(rt.state.gallery.drive_decodes() > 0);
        rt.frame(1.0 / 60.0);
        rt.frame(1.0 / 60.0);
        assert!(wiring::section_settled(&rt.state));
        assert_ne!(before, read(&mut rt), "{name} tile stayed blank after decode");
        rt.update(|s, _| s.section = Section::Albums);
        rt.frame(1.0 / 60.0);
        assert!(
            rt.state.gallery.model.tiles.is_empty(),
            "unmounted {name} retains pixels"
        );
        rt.update(|s, _| s.section = Section::Photos);
        settle_gallery(&mut rt);
        assert!(
            rt.state.gallery.stats().tiles_ready > 0,
            "Home must repaint after {name}"
        );
    }
}
