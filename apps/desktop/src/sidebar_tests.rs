//! The navigation sidebar's runtime behaviour: the wide panel's 200 ms slide, the narrow
//! drawer's 225/300 ms slide and backdrop, Escape and outside dismissal, focus hand-off and
//! reduced motion, plus the 30-row transition table over `step`.
use super::*;
use crate::sidebar::{SidebarEvent, SidebarState};
use rune::{Color, Env, Key, KeyEvent};

const FRAME: f64 = 1.0 / 60.0;
const WIDE: (f32, f32) = space::WINDOW;
const NARROW: (f32, f32) = (800.0, 700.0);
/// The wide slot's width after 50 ms of the 200 ms `cubic-bezier(0.32, 0.72, 0, 1)` slide:
/// `328 × y(0.25) = 255.555`. An independent cubic-bezier solve, not `Easing::eval`.
const QUARTER_CURVE_WIDTH: f32 = 255.56;
/// The same curve at 75 % of the time: `328 × y(0.75) = 325.49`.
const THREE_QUARTER_CURVE_WIDTH: f32 = 325.49;

fn runtime(size: (f32, f32), reduced: bool) -> rune::Runtime<State> {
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
    .headless_runtime(size, env);
    rt.set_system_reduced_motion(reduced);
    rt.frame(0.0);
    rt.frame(FRAME);
    rt
}

fn element(rt: &rune::Runtime<State>, key: &str) -> Option<[f32; 4]> {
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key))
        .map(|e| e.rect)
}

fn info(rt: &rune::Runtime<State>, key: &str) -> rune::ElementInfo {
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("{key} not found"))
}

fn width(rt: &rune::Runtime<State>, key: &str) -> f32 {
    element(rt, key).map_or(0.0, |r| r[2])
}

fn click(rt: &mut rune::Runtime<State>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("{key} not found"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
}

fn escape(rt: &mut rune::Runtime<State>) {
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(0.0);
}

/// Frames until nothing animates, then one long frame to retire completed tracks.
fn settle(rt: &mut rune::Runtime<State>) {
    for _ in 0..240 {
        rt.frame(FRAME);
        if !rt.animating {
            rt.frame(1.0);
            assert!(!rt.animating, "motion resumed after it settled");
            return;
        }
    }
    panic!("the sidebar did not settle");
}

#[test]
fn wide_toggle_slides_the_panel_on_electrons_curve_and_settles() {
    let mut rt = runtime(WIDE, false);
    assert_eq!(rt.state.sidebar.state, SidebarState::Wide { panel_open: false });
    assert_eq!(width(&rt, "sidebar-slot"), 0.0);
    click(&mut rt, "nav-toggle");
    assert_eq!(rt.state.sidebar.state, SidebarState::Wide { panel_open: true });
    rt.frame(0.05);
    let quarter = width(&rt, "sidebar-slot");
    assert!(
        (quarter - QUARTER_CURVE_WIDTH).abs() <= 1.5,
        "50 ms into the 200 ms curve the panel is {quarter}, expected {QUARTER_CURVE_WIDTH}"
    );
    // No opacity fade under normal motion: the official slider is opaque (`NavigationSlide.tsx:56-63`).
    assert!(
        info(&rt, "sidebar-body").opacity > 0.99,
        "the panel is opaque while sliding"
    );
    // The card rides the panel's right edge on the same curve, so the motion is one push.
    let card = element(&rt, "content").expect("card");
    let expected_card_x = 72.0 + QUARTER_CURVE_WIDTH;
    assert!(
        (card[0] - expected_card_x).abs() <= 1.5,
        "the card is at x {} at 50 ms, expected {expected_card_x}",
        card[0]
    );
    // The panel content's trailing edge meets the card's leading edge on the same curve.
    let panel = element(&rt, "sidebar-body").expect("panel body");
    let expected_panel_x = expected_card_x - 328.0;
    assert!(
        (panel[0] - expected_panel_x).abs() <= 1.5,
        "the panel body is at x {} at 50 ms, expected {expected_panel_x}",
        panel[0]
    );
    rt.frame(0.1);
    let three_quarter = width(&rt, "sidebar-slot");
    assert!(
        (three_quarter - THREE_QUARTER_CURVE_WIDTH).abs() <= 1.5,
        "150 ms into the curve the panel is {three_quarter}, expected {THREE_QUARTER_CURVE_WIDTH}"
    );
    rt.pointer_move(600.0, 650.0);
    settle(&mut rt);
    assert_eq!(width(&rt, "sidebar-slot"), 328.0);
    // The panel's content rides the slot's trailing edge to x = 72.
    let panel = element(&rt, "sidebar-body").expect("panel body");
    assert!((panel[0] - 72.0).abs() < 0.1, "panel body at x {}", panel[0]);
    // Nothing moves once it settles.
    let before: Vec<_> = rt.elements().into_iter().map(|e| (e.key, e.rect)).collect();
    rt.frame(1.0);
    let after: Vec<_> = rt.elements().into_iter().map(|e| (e.key, e.rect)).collect();
    assert_eq!(before, after);
    assert!(!rt.animating);
}

#[test]
fn wide_toggle_slides_the_panel_closed_and_returns_the_card() {
    let mut rt = runtime(WIDE, false);
    click(&mut rt, "nav-toggle");
    rt.frame(0.5);
    let open_card = element(&rt, "content").expect("card");
    assert!((open_card[0] - 400.0).abs() < 0.1, "open card at x {}", open_card[0]);
    click(&mut rt, "nav-toggle");
    assert_eq!(rt.state.sidebar.state, SidebarState::Wide { panel_open: false });
    rt.frame(0.05);
    let quarter = width(&rt, "sidebar-slot");
    let expected = 328.0 - QUARTER_CURVE_WIDTH;
    assert!(
        (quarter - expected).abs() <= 1.5,
        "50 ms into closing the panel is {quarter}, expected {expected}"
    );
    rt.pointer_move(600.0, 650.0);
    settle(&mut rt);
    assert_eq!(width(&rt, "sidebar-slot"), 0.0);
    let closed_card = element(&rt, "content").expect("card");
    assert!(
        (closed_card[0] - 72.0).abs() < 0.1,
        "closed card at x {}",
        closed_card[0]
    );
    // The closed panel rests exactly one panel width left, under the opaque rail.
    let closed_panel = element(&rt, "sidebar-body").expect("panel body");
    assert!(
        (closed_panel[0] - (72.0 - 328.0)).abs() < 0.1,
        "closed panel at x {}",
        closed_panel[0]
    );
}

#[test]
fn wide_panel_has_no_backdrop_and_escape_leaves_it_open() {
    let mut rt = runtime(WIDE, false);
    click(&mut rt, "nav-toggle");
    assert!(element(&rt, "sidebar-backdrop").is_none());
    escape(&mut rt);
    assert_eq!(rt.state.sidebar.state, SidebarState::Wide { panel_open: true });
    assert_eq!(rt.presented_focus_key(), Some("nav-toggle"));
}

#[test]
fn narrow_toggle_opens_the_drawer_with_focus_inside() {
    let mut rt = runtime(NARROW, false);
    assert!(matches!(rt.state.sidebar.state, SidebarState::Narrow { .. }));
    click(&mut rt, "nav-toggle");
    assert_eq!(
        rt.state.sidebar.state,
        SidebarState::Narrow {
            drawer_open: true,
            panel_open: false
        }
    );
    let start = element(&rt, "sidebar-drawer").expect("drawer mounted");
    assert_eq!(start[0], -440.0, "the drawer enters from its left edge");
    assert_eq!(start[2], 440.0);
    assert!(
        element(&rt, "sidebar-backdrop").is_some(),
        "the backdrop mounts with the drawer"
    );
    assert_eq!(rt.presented_focus_key(), Some("sidebar-close"));
    // The wide panel slot stays empty at narrow.
    assert_eq!(width(&rt, "sidebar-slot"), 0.0);
    rt.frame(0.1);
    let mid = element(&rt, "sidebar-drawer").expect("drawer sliding")[0];
    // 100 ms of MUI's 225 ms easeOut slide: -440 × (1 - 0.7955) = -90.0.
    assert!(
        (mid - (-90.0)).abs() <= 2.0,
        "the drawer is at x {mid} at 100 ms, expected -90.0"
    );
    settle(&mut rt);
    assert_eq!(element(&rt, "sidebar-drawer").expect("drawer open")[0], 0.0);
    let backdrop = info(&rt, "sidebar-backdrop");
    assert_eq!(
        backdrop.fill,
        Color::BLACK.alpha(0.4),
        "the drawer's backdrop is black 40%"
    );
    assert!(backdrop.opacity > 0.99, "the backdrop is opaque when open");
}

#[test]
fn a_window_narrower_than_the_drawer_keeps_close_on_screen() {
    let mut rt = runtime((390.0, 710.0), false);
    click(&mut rt, "nav-toggle");
    settle(&mut rt);
    let drawer = element(&rt, "sidebar-drawer").expect("drawer mounted");
    assert_eq!(drawer[2], 390.0, "the paper shrinks to the window");
    let close = rt.find("sidebar-close").expect("close drawn");
    assert!(close.0 < 390.0, "close at x {} inside the window", close.0);
    click(&mut rt, "sidebar-close");
    assert_eq!(
        rt.state.sidebar.state,
        SidebarState::Narrow {
            drawer_open: false,
            panel_open: false
        }
    );
}

#[test]
fn narrow_escape_closes_the_drawer_and_returns_focus_to_the_toggle() {
    let mut rt = runtime(NARROW, false);
    click(&mut rt, "nav-toggle");
    escape(&mut rt);
    assert_eq!(
        rt.state.sidebar.state,
        SidebarState::Narrow {
            drawer_open: false,
            panel_open: false
        }
    );
    assert_eq!(rt.presented_focus_key(), Some("nav-toggle"));
    settle(&mut rt);
    assert!(element(&rt, "sidebar-drawer").is_none(), "the exit is done");
    assert!(element(&rt, "sidebar-backdrop").is_none());
}

#[test]
fn narrow_backdrop_press_closes_the_drawer() {
    let mut rt = runtime(NARROW, false);
    click(&mut rt, "nav-toggle");
    // 800 wide, 440 drawer: (650, 350) is over the backdrop.
    rt.pointer_down(650.0, 350.0);
    rt.pointer_up(650.0, 350.0);
    rt.frame(0.0);
    assert_eq!(
        rt.state.sidebar.state,
        SidebarState::Narrow {
            drawer_open: false,
            panel_open: false
        }
    );
    assert_eq!(rt.presented_focus_key(), Some("nav-toggle"));
}

#[test]
fn narrow_close_button_closes_the_drawer() {
    let mut rt = runtime(NARROW, false);
    click(&mut rt, "nav-toggle");
    settle(&mut rt);
    click(&mut rt, "sidebar-close");
    assert_eq!(
        rt.state.sidebar.state,
        SidebarState::Narrow {
            drawer_open: false,
            panel_open: false
        }
    );
    assert_eq!(rt.presented_focus_key(), Some("nav-toggle"));
    // 150 ms of MUI's 300 ms sharp exit (the theme's `leavingScreen`): -440 × 0.5 = -220.
    rt.frame(0.15);
    let mid = element(&rt, "sidebar-drawer").expect("drawer exiting")[0];
    assert!(
        (mid - (-220.0)).abs() <= 2.0,
        "the drawer is at x {mid} at 150 ms of its exit, expected -220.0"
    );
    settle(&mut rt);
    assert!(element(&rt, "sidebar-drawer").is_none());
}

#[test]
fn reduced_motion_lands_the_wide_panel_at_once() {
    let mut rt = runtime(WIDE, true);
    click(&mut rt, "nav-toggle");
    rt.frame(0.0);
    assert_eq!(width(&rt, "sidebar-slot"), 328.0, "reduce motion skips the slide");
    assert_eq!(element(&rt, "content").expect("card")[0], 400.0);
    // The reduced branch keeps `NavigationSlide`'s 150 ms opacity fade in place of motion.
    assert!(info(&rt, "sidebar-body").opacity < 0.1, "the panel starts transparent");
    rt.frame(0.15);
    assert!(
        info(&rt, "sidebar-body").opacity > 0.9,
        "the panel fades in without moving"
    );
}

#[test]
fn reduced_motion_lands_the_drawer_without_sliding() {
    let mut rt = runtime(NARROW, true);
    click(&mut rt, "nav-toggle");
    rt.frame(0.0);
    let drawer = element(&rt, "sidebar-drawer").expect("drawer mounted");
    assert_eq!(drawer[0], 0.0, "reduce motion never offsets the drawer");
    // Presence may still crossfade; it must settle.
    settle(&mut rt);
    assert!(element(&rt, "sidebar-backdrop").is_some());
}

#[test]
fn widening_the_window_closes_the_drawer_and_returns_focus() {
    let mut rt = runtime(NARROW, false);
    click(&mut rt, "nav-toggle");
    assert_eq!(rt.presented_focus_key(), Some("sidebar-close"));
    rt.set_viewport(WIDE, 1.0);
    rt.frame(FRAME);
    rt.frame(FRAME);
    assert_eq!(rt.state.sidebar.state, SidebarState::Wide { panel_open: false });
    assert_eq!(rt.presented_focus_key(), Some("nav-toggle"));
    rt.frame(FRAME);
    assert!(element(&rt, "sidebar-drawer").is_none());
}

#[test]
fn a_section_without_navigation_disables_the_toggle() {
    let mut rt = runtime(WIDE, false);
    rt.update(|s, _| s.section = Section::Search);
    rt.frame(0.0);
    let (x, y) = rt.find("nav-toggle").expect("toggle drawn");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
    assert_eq!(rt.state.sidebar.state, SidebarState::Wide { panel_open: false });
}

#[test]
fn the_drawer_is_modal_and_the_wide_panel_is_not() {
    // The wide panel leaves the game surface reachable; the drawer makes the background inert.
    let mut wide = runtime(WIDE, false);
    click(&mut wide, "nav-toggle");
    let (x, y) = wide.find("rail-albums").expect("rail button");
    wide.pointer_down(x, y);
    wide.pointer_up(x, y);
    wide.frame(0.0);
    assert_eq!(
        wide.state.section,
        Section::Albums,
        "a wide panel does not block the rail"
    );

    let mut narrow = runtime(NARROW, false);
    click(&mut narrow, "nav-toggle");
    let (x, y) = narrow.find("rail-albums").expect("rail button");
    narrow.pointer_down(x, y);
    narrow.pointer_up(x, y);
    narrow.frame(0.0);
    assert_eq!(narrow.state.section, Section::Photos, "the drawer blocks the rail");
}

#[test]
fn the_closed_panel_is_inert_and_the_toggle_reports_expanded() {
    let mut rt = runtime(WIDE, false);
    let toggle = info(&rt, "nav-toggle");
    assert_eq!(toggle.label.as_deref(), Some("Show navigation panel"));
    assert_eq!(toggle.expanded, Some(false));
    assert!(info(&rt, "sidebar-body").inert, "closed panel is inert");
    click(&mut rt, "nav-toggle");
    settle(&mut rt);
    let toggle = info(&rt, "nav-toggle");
    assert_eq!(toggle.label.as_deref(), Some("Hide navigation panel"));
    assert_eq!(toggle.expanded, Some(true));
    assert!(!info(&rt, "sidebar-body").inert, "open panel is interactive");
}

#[test]
fn toggling_closed_mid_open_retargets_on_the_same_slide() {
    let mut rt = runtime(WIDE, false);
    click(&mut rt, "nav-toggle");
    rt.frame(0.05);
    assert!((width(&rt, "sidebar-slot") - QUARTER_CURVE_WIDTH).abs() <= 1.5);
    click(&mut rt, "nav-toggle");
    assert_eq!(rt.state.sidebar.state, SidebarState::Wide { panel_open: false });
    let at_toggle = width(&rt, "sidebar-slot");
    assert!(
        at_toggle > 200.0 && at_toggle < 328.0,
        "the panel keeps its position at the interrupt, got {at_toggle}"
    );
    settle(&mut rt);
    assert_eq!(width(&rt, "sidebar-slot"), 0.0);
    assert_eq!(element(&rt, "content").expect("card")[0], 72.0);
    assert_eq!(element(&rt, "sidebar-body").expect("body")[0], -256.0);
}

#[test]
fn narrowing_and_widening_mid_slide_keep_the_panel_state() {
    let mut rt = runtime(WIDE, false);
    click(&mut rt, "nav-toggle");
    rt.frame(0.05);
    rt.set_viewport(NARROW, 1.0);
    rt.frame(FRAME);
    rt.frame(FRAME);
    assert_eq!(
        rt.state.sidebar.state,
        SidebarState::Narrow {
            drawer_open: false,
            panel_open: true
        },
        "the wide panel's open state survives a narrow layout"
    );
    settle(&mut rt);
    assert_eq!(width(&rt, "sidebar-slot"), 0.0);
    assert_eq!(element(&rt, "content").expect("card")[0], 72.0);
    rt.set_viewport(WIDE, 1.0);
    rt.frame(FRAME);
    rt.frame(FRAME);
    assert_eq!(rt.state.sidebar.state, SidebarState::Wide { panel_open: true });
    settle(&mut rt);
    assert_eq!(width(&rt, "sidebar-slot"), 328.0);
    assert_eq!(element(&rt, "content").expect("card")[0], 400.0);
}

#[test]
fn mid_exit_escape_and_backdrop_do_not_revive_the_drawer() {
    let mut rt = runtime(NARROW, false);
    click(&mut rt, "nav-toggle");
    settle(&mut rt);
    click(&mut rt, "sidebar-close");
    assert_eq!(rt.presented_focus_key(), Some("nav-toggle"));
    rt.frame(0.05);
    assert!(element(&rt, "sidebar-drawer").is_some(), "the exit is playing");
    escape(&mut rt);
    rt.pointer_down(650.0, 350.0);
    rt.pointer_up(650.0, 350.0);
    rt.frame(0.0);
    assert_eq!(
        rt.state.sidebar.state,
        SidebarState::Narrow {
            drawer_open: false,
            panel_open: false
        },
        "mid-exit input cannot reopen the drawer"
    );
    settle(&mut rt);
    assert!(element(&rt, "sidebar-drawer").is_none());
    assert!(element(&rt, "sidebar-backdrop").is_none());
}

#[test]
fn switching_sections_under_an_open_drawer_keeps_the_state_and_hides_it() {
    let mut rt = runtime(NARROW, false);
    click(&mut rt, "nav-toggle");
    settle(&mut rt);
    assert_eq!(
        rt.state.sidebar.state,
        SidebarState::Narrow {
            drawer_open: true,
            panel_open: false
        }
    );
    rt.update(|s, _| s.section = Section::Search);
    rt.frame(0.0);
    rt.frame(FRAME);
    assert_eq!(
        rt.state.sidebar.state,
        SidebarState::Narrow {
            drawer_open: true,
            panel_open: false
        },
        "the drawer state survives a section without navigation"
    );
    let toggle = info(&rt, "nav-toggle");
    assert_eq!(toggle.label.as_deref(), Some("Show navigation panel"));
    assert_eq!(toggle.expanded, Some(false), "a disabled toggle reports closed");
    settle(&mut rt);
    assert!(element(&rt, "sidebar-drawer").is_none());
    let search_focus = rt.presented_focus_key().map(str::to_owned);
    assert_eq!(
        search_focus, None,
        "hiding the drawer under a disabled toggle leaves no focus"
    );
    rt.update(|s, _| s.section = Section::Photos);
    rt.frame(0.0);
    rt.frame(FRAME);
    assert_eq!(
        rt.state.sidebar.state,
        SidebarState::Narrow {
            drawer_open: true,
            panel_open: false
        }
    );
    assert!(
        element(&rt, "sidebar-drawer").is_some(),
        "returning to a navigating section shows the still-open drawer"
    );
    settle(&mut rt);
    assert_eq!(
        rt.presented_focus_key(),
        Some("sidebar-close"),
        "the returning drawer takes focus, so the keyboard is not stranded"
    );
}

#[test]
fn step_covers_every_state_and_event() {
    use crate::sidebar::Mode::{Narrow as NarrowMode, Wide as WideMode};
    use SidebarState::{Narrow, Wide};
    let cases = [
        (
            Wide { panel_open: false },
            SidebarEvent::Toggle { mode: WideMode },
            Wide { panel_open: true },
        ),
        (
            Wide { panel_open: false },
            SidebarEvent::Toggle { mode: NarrowMode },
            Narrow {
                drawer_open: true,
                panel_open: false,
            },
        ),
        (
            Wide { panel_open: false },
            SidebarEvent::Dismiss,
            Wide { panel_open: false },
        ),
        (
            Wide { panel_open: false },
            SidebarEvent::ModeChanged { mode: WideMode },
            Wide { panel_open: false },
        ),
        (
            Wide { panel_open: false },
            SidebarEvent::ModeChanged { mode: NarrowMode },
            Narrow {
                drawer_open: false,
                panel_open: false,
            },
        ),
        (
            Wide { panel_open: true },
            SidebarEvent::Toggle { mode: WideMode },
            Wide { panel_open: false },
        ),
        (
            Wide { panel_open: true },
            SidebarEvent::Toggle { mode: NarrowMode },
            Narrow {
                drawer_open: true,
                panel_open: true,
            },
        ),
        (
            Wide { panel_open: true },
            SidebarEvent::Dismiss,
            Wide { panel_open: true },
        ),
        (
            Wide { panel_open: true },
            SidebarEvent::ModeChanged { mode: WideMode },
            Wide { panel_open: true },
        ),
        (
            Wide { panel_open: true },
            SidebarEvent::ModeChanged { mode: NarrowMode },
            Narrow {
                drawer_open: false,
                panel_open: true,
            },
        ),
        (
            Narrow {
                drawer_open: false,
                panel_open: false,
            },
            SidebarEvent::Toggle { mode: NarrowMode },
            Narrow {
                drawer_open: true,
                panel_open: false,
            },
        ),
        (
            Narrow {
                drawer_open: false,
                panel_open: false,
            },
            SidebarEvent::Toggle { mode: WideMode },
            Wide { panel_open: false },
        ),
        (
            Narrow {
                drawer_open: false,
                panel_open: false,
            },
            SidebarEvent::Dismiss,
            Narrow {
                drawer_open: false,
                panel_open: false,
            },
        ),
        (
            Narrow {
                drawer_open: false,
                panel_open: false,
            },
            SidebarEvent::ModeChanged { mode: NarrowMode },
            Narrow {
                drawer_open: false,
                panel_open: false,
            },
        ),
        (
            Narrow {
                drawer_open: false,
                panel_open: false,
            },
            SidebarEvent::ModeChanged { mode: WideMode },
            Wide { panel_open: false },
        ),
        (
            Narrow {
                drawer_open: false,
                panel_open: true,
            },
            SidebarEvent::Toggle { mode: NarrowMode },
            Narrow {
                drawer_open: true,
                panel_open: true,
            },
        ),
        (
            Narrow {
                drawer_open: false,
                panel_open: true,
            },
            SidebarEvent::Toggle { mode: WideMode },
            Wide { panel_open: true },
        ),
        (
            Narrow {
                drawer_open: false,
                panel_open: true,
            },
            SidebarEvent::Dismiss,
            Narrow {
                drawer_open: false,
                panel_open: true,
            },
        ),
        (
            Narrow {
                drawer_open: false,
                panel_open: true,
            },
            SidebarEvent::ModeChanged { mode: NarrowMode },
            Narrow {
                drawer_open: false,
                panel_open: true,
            },
        ),
        (
            Narrow {
                drawer_open: false,
                panel_open: true,
            },
            SidebarEvent::ModeChanged { mode: WideMode },
            Wide { panel_open: true },
        ),
        (
            Narrow {
                drawer_open: true,
                panel_open: false,
            },
            SidebarEvent::Toggle { mode: NarrowMode },
            Narrow {
                drawer_open: false,
                panel_open: false,
            },
        ),
        (
            Narrow {
                drawer_open: true,
                panel_open: false,
            },
            SidebarEvent::Toggle { mode: WideMode },
            Wide { panel_open: false },
        ),
        (
            Narrow {
                drawer_open: true,
                panel_open: false,
            },
            SidebarEvent::Dismiss,
            Narrow {
                drawer_open: false,
                panel_open: false,
            },
        ),
        (
            Narrow {
                drawer_open: true,
                panel_open: false,
            },
            SidebarEvent::ModeChanged { mode: NarrowMode },
            Narrow {
                drawer_open: true,
                panel_open: false,
            },
        ),
        (
            Narrow {
                drawer_open: true,
                panel_open: false,
            },
            SidebarEvent::ModeChanged { mode: WideMode },
            Wide { panel_open: false },
        ),
        (
            Narrow {
                drawer_open: true,
                panel_open: true,
            },
            SidebarEvent::Toggle { mode: NarrowMode },
            Narrow {
                drawer_open: false,
                panel_open: true,
            },
        ),
        (
            Narrow {
                drawer_open: true,
                panel_open: true,
            },
            SidebarEvent::Toggle { mode: WideMode },
            Wide { panel_open: true },
        ),
        (
            Narrow {
                drawer_open: true,
                panel_open: true,
            },
            SidebarEvent::Dismiss,
            Narrow {
                drawer_open: false,
                panel_open: true,
            },
        ),
        (
            Narrow {
                drawer_open: true,
                panel_open: true,
            },
            SidebarEvent::ModeChanged { mode: NarrowMode },
            Narrow {
                drawer_open: true,
                panel_open: true,
            },
        ),
        (
            Narrow {
                drawer_open: true,
                panel_open: true,
            },
            SidebarEvent::ModeChanged { mode: WideMode },
            Wide { panel_open: true },
        ),
    ];
    for (start, event, want_state) in cases {
        let mut state = start;
        crate::sidebar::step(&mut state, event);
        assert_eq!(state, want_state, "{start:?} + {event:?}");
    }
}
