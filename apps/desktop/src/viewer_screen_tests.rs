//! Real Rune input/scene probes; synthetic answers only, no service or OS fullscreen.
use super::*;
use ente_feature_viewer::Viewport;
use ente_feature_viewer::{
    ControlsState, DecodedImage, FileKind, FullSource, SlotState, Source, ViewerEffect, ViewerEvent, ViewerItem,
    ViewerState, ZoomState,
};
use rune::{Env, Key, KeyEvent, MagnifyEvent, TouchPhase, WheelEvent};

fn scene_rt(scene: &str, dark: bool, size: (f32, f32)) -> rune::Runtime<State> {
    let mut rt = app(&Options {
        fixture: Some(0),
        ..Options::default()
    })
    .headless_runtime(size, Env::new(dark, 1.0));
    let Some((_, apply)) = spec().scenes.iter().find(|(n, _)| *n == scene) else {
        panic!("scene {scene}");
    };
    apply(&mut rt.state);
    rt.frame(0.0);
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    rt
}
fn open(rt: &rune::Runtime<State>) -> &ente_feature_viewer::OpenViewer {
    let ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer closed");
    };
    open
}
fn focus(rt: &rune::Runtime<State>) {
    assert_eq!(rt.presented_focus_key(), Some("viewer"));
}
fn press(rt: &mut rune::Runtime<State>, key: &str, modality: usize) {
    let Some((x, y)) = rt.find(key) else {
        panic!("missing control {key}");
    };
    match modality {
        0 => {
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
        }
        1 | 3 => {
            rt.update(|_, tx| tx.focus(key, true));
            rt.frame(0.0);
            rt.key(KeyEvent::from(if modality == 1 {
                Key::Enter
            } else {
                Key::Text(" ".into())
            }));
        }
        2 => {
            rt.touch(1, TouchPhase::Started, x, y, 0.0);
            rt.touch(1, TouchPhase::Ended, x, y, 0.05);
        }
        _ => unreachable!(),
    }
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
}

#[test]
fn every_scene_exposes_its_visible_content_in_both_themes() {
    for &scene in ente_feature_viewer::fixture::SCENES {
        for dark in [false, true] {
            let size = if scene == "viewer-narrow" {
                (390.0, 710.0)
            } else {
                space::WINDOW
            };
            let rt = scene_rt(scene, dark, size);
            // photoswipe.css:1204-1206: fullscreen hides the #000 island
            // surface, showing the #161616 ground; windowed scenes keep it.
            let fullscreen = matches!(scene, "viewer-fullscreen" | "viewer-auto-hidden");
            assert_eq!(rt.find("viewer-surface").is_some(), !fullscreen, "{scene}");
            let hidden = matches!(
                scene,
                "viewer-controls-hidden" | "viewer-auto-hidden" | "viewer-locked-hidden"
            );
            assert_eq!(rt.find("viewer-close").is_none(), hidden, "{scene}");
            let texts: Vec<_> = rt.elements().into_iter().filter_map(|e| e.text).collect();
            // Status words and percentage are separate elements
            // (photoswipe-core.ts:1097-1155).
            let status: &[&str] = match scene {
                "viewer-loading" | "viewer-backoff" => &["Preparing download"],
                "viewer-progress" => &["Downloading", "42%"],
                "viewer-progress-unknown" => &["Downloading"],
                "viewer-decoding" | "viewer-decrypting" => &["Decrypting"],
                "viewer-failed-retry" => &["Couldn't download"],
                "viewer-failed-permanent" => &["This file could not be previewed"],
                "viewer-unsupported" | "viewer-live-photo" | "viewer-unknown" => &["This file could not be previewed"],
                _ => &[],
            };
            for status in status {
                assert!(texts.iter().any(|s| s == status), "{scene}: {texts:?}");
            }
            assert_eq!(
                rt.find("viewer-retry").is_some(),
                scene == "viewer-failed-retry",
                "{scene}"
            );
            assert_eq!(rt.find("viewer-image").is_some(), status.is_empty(), "{scene}");
            // data-source-core.ts:240-255: the grid thumbnail stays visible until
            // the full image paints; stills show it while fetching, decoding or
            // failed, never beside the painted full image or for non-images.
            let thumb = matches!(
                scene,
                "viewer-loading"
                    | "viewer-progress"
                    | "viewer-progress-unknown"
                    | "viewer-decoding"
                    | "viewer-failed-retry"
                    | "viewer-failed-permanent"
            );
            assert_eq!(rt.find("viewer-thumb").is_some(), thumb, "{scene}");
            if scene == "viewer-loading" {
                // Blur-up: the 192x120 thumb lays out at the 1600x1000 full-image
                // dims (matching aspect ratios), fit into the 1170x710 viewport.
                let Some(([x, y, w, h], _)) = rt.presented("viewer-thumb") else {
                    panic!("thumb rect");
                };
                assert!(
                    (x - 91.0).abs() < 1.0
                        && (y - 46.25).abs() < 1.0
                        && (w - 988.0).abs() < 1.0
                        && (h - 617.5).abs() < 1.0,
                    "thumb rect [{x}, {y}, {w}, {h}]"
                );
            }
        }
    }
}

#[test]
fn controls_activate_by_mouse_enter_and_touch_and_return_focus() {
    for modality in 0..4 {
        for (key, scene) in [
            ("viewer-next", "viewer-ready-fit"),
            ("viewer-prev", "viewer-ready-fit"),
            ("viewer-zoom", "viewer-ready-fit"),
            ("viewer-fullscreen", "viewer-ready-fit"),
            ("viewer-retry", "viewer-failed-retry"),
            ("viewer-close", "viewer-ready-fit"),
        ] {
            let mut rt = scene_rt(scene, true, space::WINDOW);
            press(&mut rt, key, modality);
            if key == "viewer-close" {
                assert!(!rt.state.viewer.state().is_open());
                assert_eq!(rt.presented_focus_key(), Some("viewer-closed"));
                continue;
            }
            focus(&rt);
            let open = open(&rt);
            match key {
                "viewer-next" => assert_eq!(open.current_item().id, 2),
                "viewer-prev" => assert_eq!(open.current_item().id, 3),
                "viewer-zoom" => assert!(matches!(open_zoom(&rt), ZoomState::Zoomed { .. })),
                "viewer-fullscreen" => assert!(controls(&rt).is_fullscreen()),
                "viewer-retry" => assert!(matches!(
                    open.current_slot().map(|s| &s.state),
                    Some(SlotState::Fetching { .. })
                )),
                _ => unreachable!(),
            }
        }
    }
}

// Readonly public state accessors also make app-level integration probes possible.
fn open_zoom(rt: &rune::Runtime<State>) -> ZoomState {
    open(rt).zoom()
}
fn controls(rt: &rune::Runtime<State>) -> ControlsState {
    open(rt).controls()
}

#[test]
fn wheel_pinch_keys_and_drag_use_the_same_measured_geometry() {
    for size in [space::WINDOW, (390.0, 710.0), (390.0, 844.0)] {
        let mut rt = scene_rt("viewer-ready-fit", true, size);
        let Some(([x, y, w, h], _)) = rt.presented("viewer-image") else {
            panic!("image rect");
        };
        // Pan area mirrors `pan_area`: 182/70 pt pads wide, 16/16 below 450.
        let fit = ((size.0 - if size.0 < 450.0 { 16.0 } else { 182.0 }) / 1600.0)
            .min((size.1 - if size.0 < 450.0 { 16.0 } else { 70.0 }) / 1000.0)
            .min(1.0);
        assert!((w - 1600.0 * fit).abs() < 1.0 && (h - 1000.0 * fit).abs() < 1.0);
        assert!((x + w * 0.5 - size.0 * 0.5).abs() < 1.0 && (y + h * 0.5 - size.1 * 0.5).abs() < 1.0);
        rt.wheel_event(WheelEvent::new(0.0, 200.0).at(size.0 * 0.5 + 40.0, size.1 * 0.5));
        rt.frame(0.0);
        focus(&rt);
        let ZoomState::Zoomed { scale, pan_x, .. } = open_zoom(&rt) else {
            panic!("wheel must zoom");
        };
        assert!((scale - fit * 1.319_508).abs() < 0.001);
        assert!(pan_x < 0.0, "off-centre wheel focal point");
        rt.magnify_event(MagnifyEvent::new(0.2).at(size.0 * 0.5, size.1 * 0.5));
        rt.frame(0.0);
        focus(&rt);
        let ZoomState::Zoomed { scale: next, .. } = open_zoom(&rt) else {
            panic!("pinch");
        };
        assert!((next - scale * 1.2).abs() < 0.001);
        rt.pointer_down(size.0 * 0.5, size.1 * 0.5);
        rt.pointer_move(size.0 * 0.5 - 20.0, size.1 * 0.5 + 10.0);
        rt.frame(0.0);
        rt.pointer_move(size.0 * 0.5 - 40.0, size.1 * 0.5 + 20.0);
        rt.frame(0.0);
        rt.pointer_up(size.0 * 0.5 - 50.0, size.1 * 0.5 + 25.0);
        rt.frame(0.0);
        focus(&rt);
        let ZoomState::Zoomed {
            pan_x: drag_x,
            pan_y: drag_y,
            ..
        } = open_zoom(&rt)
        else {
            panic!("drag must not click-zoom");
        };
        assert!((drag_x - pan_x * 1.2 + 50.0).abs() < 1.0, "incremental pan {drag_x}");
        rt.settle_all();
        rt.frame(0.0);
        let Some(([draw_x, draw_y, draw_w, draw_h], _)) = rt.presented("viewer-image") else {
            panic!("zoomed image");
        };
        assert!((draw_w - 1600.0 * next).abs() < 1.0 && (draw_h - 1000.0 * next).abs() < 1.0);
        assert!((draw_x + draw_w * 0.5 - size.0 * 0.5 - drag_x).abs() < 1.0);
        assert!((draw_y + draw_h * 0.5 - size.1 * 0.5 - drag_y).abs() < 1.0);
        rt.key(KeyEvent::from(Key::Right));
        rt.frame(0.0);
        assert_eq!(open(&rt).current_item().id, 2);
        focus(&rt);
    }
}

#[test]
fn image_click_background_tap_and_pointer_move_have_distinct_behaviour() {
    let mut rt = scene_rt("viewer-ready-fit", true, space::WINDOW);
    rt.pointer_down(585.0, 355.0);
    rt.pointer_up(585.0, 355.0);
    rt.frame(0.0);
    assert!(matches!(open_zoom(&rt), ZoomState::Zoomed { .. }));
    focus(&rt);
    // Margin outside the image toggles controls instead of zooming/closing.
    rt.state.viewer.dispatch(0.0, ViewerEvent::ToggleZoom);
    rt.invalidate();
    rt.frame(0.0);
    rt.pointer_down(18.0, 110.0);
    rt.pointer_up(18.0, 110.0);
    rt.frame(0.0);
    assert_eq!(controls(&rt), ControlsState::WindowedHidden);
    focus(&rt);
    let mut rt = scene_rt("viewer-fullscreen", true, space::WINDOW);
    rt.touch(1, TouchPhase::Started, 585.0, 355.0, 0.0);
    rt.touch(1, TouchPhase::Ended, 585.0, 355.0, 0.05);
    rt.frame(0.0);
    assert_eq!(controls(&rt), ControlsState::FullscreenAutoHidden);
    assert_eq!(open_zoom(&rt), ZoomState::Fit);
    focus(&rt);
    rt.pointer_move(590.0, 360.0);
    rt.frame(0.0);
    assert!(controls(&rt).is_visible());
}

#[test]
fn over_limit_decode_paints_after_host_resample() {
    // Resample protocol (issue #57): an over-limit decode emits Resample
    // instead of painting; the thumbnail shows while the host downscales, and
    // the answer paints through the normal path — never an error, never blank.
    let mut rt = scene_rt("viewer-loading", true, space::WINDOW);
    let ViewerState::Open(open) = rt.state.viewer.state() else {
        panic!("viewer closed");
    };
    let attempt = match &open.current_slot().expect("current slot").state {
        SlotState::Fetching { attempt, .. } => *attempt,
        _ => panic!("no live fetch"),
    };
    let fx = rt.state.viewer.dispatch(
        0.0,
        ViewerEvent::FetchReady {
            file_id: 1,
            attempt,
            source: FullSource::Synthetic { seed: 1 },
        },
    );
    let decode = fx
        .iter()
        .find_map(|e| match e {
            ViewerEffect::DecodeFull { attempt, .. } => Some(*attempt),
            _ => None,
        })
        .expect("decode issued");
    let fx = rt.state.viewer.dispatch(
        0.0,
        ViewerEvent::Decoded {
            file_id: 1,
            attempt: decode,
            result: Ok(DecodedImage {
                rgba: ente_media::Rgba {
                    width: 9000,
                    height: 1000,
                    pixels: vec![0xAA; 9000 * 1000 * 4],
                },
                exif: None,
            }),
        },
    );
    assert!(
        fx.iter().any(|e| matches!(e, ViewerEffect::Resample { .. })),
        "over-limit decode asks the host to resample: {fx:?}"
    );
    rt.invalidate();
    rt.frame(0.0);
    assert!(rt.find("viewer-thumb").is_some(), "placeholder while resampling");
    assert!(rt.find("viewer-image").is_none(), "nothing paints before the answer");
    assert!(rt.find("viewer-error").is_none(), "never terminal");
    // The host answers with fittable pixels (8192x910 for a 9000x1000 still).
    rt.state.viewer.dispatch(
        1.0,
        ViewerEvent::Decoded {
            file_id: 1,
            attempt: decode,
            result: Ok(DecodedImage {
                rgba: ente_media::Rgba {
                    width: 8192,
                    height: 910,
                    pixels: vec![0xAA; 8192 * 910 * 4],
                },
                exif: None,
            }),
        },
    );
    rt.invalidate();
    rt.frame(0.0);
    assert!(rt.find("viewer-image").is_some(), "resampled image paints");
    assert!(rt.find("viewer-thumb").is_none(), "thumbnail yields to paint");
    assert!(rt.find("viewer-error").is_none(), "never terminal");
    assert!(rt.find("viewer-retry").is_none(), "no retry offered");
    assert!(rt.find("viewer-zoom").is_some(), "zoom stays live on paint");
}

#[test]
fn narrow_progress_shows_only_the_percentage() {
    // photoswipe-core.ts:1097-1155: below 450 px the status words hide and the
    // percentage carries the state on its own.
    let rt = scene_rt("viewer-progress", true, (390.0, 710.0));
    let texts: Vec<_> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(texts.iter().any(|s| s == "42%"), "{texts:?}");
    assert!(!texts.iter().any(|s| s == "Downloading"), "{texts:?}");
}

#[test]
#[ignore = "needs Rune touch modality on moves; the tap ends hidden until then (see docs/parity/ledger.md)"]
fn touch_tap_on_autohidden_fullscreen_reveals() {
    // Intended: a tap on auto-hidden fullscreen controls reveals them
    // (machine: Tap on AutoHidden -> Visible). Currently Rune's touch-down
    // synthetic move reveals through PointerMoved first, so the release tap
    // toggles back to hidden and the tap ends hidden. Do not un-ignore until
    // the view can tell a touch-down move from a mouse hover.
    let mut rt = scene_rt("viewer-auto-hidden", true, space::WINDOW);
    assert_eq!(controls(&rt), ControlsState::FullscreenAutoHidden);
    rt.touch(1, TouchPhase::Started, 585.0, 355.0, 1.0);
    rt.touch(1, TouchPhase::Ended, 585.0, 355.0, 1.05);
    rt.frame(0.0);
    assert!(controls(&rt).is_visible(), "tap must reveal auto-hidden controls");
}

#[test]
fn touch_double_tap_zooms_and_cancelled_drag_never_clicks() {
    let mut rt = scene_rt("viewer-ready-fit", true, space::WINDOW);
    rt.touch(1, TouchPhase::Started, 585.0, 355.0, 0.0);
    rt.touch(1, TouchPhase::Ended, 585.0, 355.0, 0.05);
    rt.frame(0.0);
    assert_eq!(open_zoom(&rt), ZoomState::Fit);
    rt.touch(2, TouchPhase::Started, 585.0, 355.0, 0.1);
    rt.touch(2, TouchPhase::Ended, 585.0, 355.0, 0.15);
    rt.frame(0.0);
    assert!(matches!(open_zoom(&rt), ZoomState::Zoomed { .. }));
    focus(&rt);
    rt.touch(3, TouchPhase::Started, 585.0, 355.0, 0.3);
    rt.touch(3, TouchPhase::Cancelled, 585.0, 355.0, 0.35);
    rt.frame(0.0);
    assert!(matches!(open_zoom(&rt), ZoomState::Zoomed { .. }));
    // A stationary cancellation delivers no tap either: controls are untouched.
    assert_eq!(controls(&rt), ControlsState::WindowedVisible);
    focus(&rt);
}

#[test]
fn cancelled_touch_drag_pans_but_never_clicks() {
    let mut rt = scene_rt("viewer-ready-fit", true, space::WINDOW);
    rt.pointer_down(585.0, 355.0);
    rt.pointer_up(585.0, 355.0);
    rt.frame(0.0);
    let ZoomState::Zoomed { pan_x: before, .. } = open_zoom(&rt) else {
        panic!("click must zoom");
    };
    assert_eq!(controls(&rt), ControlsState::WindowedVisible);
    // The held drag pans; lifting it as Cancel delivers no tap: no zoom toggle,
    // no control toggle.
    rt.touch(9, TouchPhase::Started, 585.0, 355.0, 1.0);
    rt.touch(9, TouchPhase::Moved, 545.0, 375.0, 1.05);
    rt.touch(9, TouchPhase::Cancelled, 545.0, 375.0, 1.1);
    rt.frame(0.0);
    let ZoomState::Zoomed { pan_x: after, .. } = open_zoom(&rt) else {
        panic!("cancelled drag must not click-zoom");
    };
    assert!(
        (after - before + 40.0).abs() < 1.0,
        "held drag pans {before} -> {after}"
    );
    assert_eq!(controls(&rt), ControlsState::WindowedVisible);
    focus(&rt);
}

#[test]
fn info_and_shortcut_keys_stay_inactive_until_pr3b() {
    let mut rt = scene_rt("viewer-ready-fit", true, space::WINDOW);
    rt.key(KeyEvent::from(Key::Text("i".into())));
    rt.frame(0.0);
    rt.key(KeyEvent::from(Key::Text("?".into())));
    rt.frame(0.0);
    // No hidden overlay: arrows still navigate and Esc still closes the viewer.
    rt.key(KeyEvent::from(Key::Right));
    rt.frame(0.0);
    assert_eq!(open(&rt).current_item().id, 2);
    focus(&rt);
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(0.0);
    assert!(!rt.state.viewer.state().is_open());
    assert_eq!(rt.presented_focus_key(), Some("viewer-closed"));
}

#[test]
fn background_double_click_is_a_no_op_after_two_toggles() {
    // The two ordinary background taps toggle hidden then visible; the paired
    // double-press must not toggle a third time and end hidden.
    let mut rt = scene_rt("viewer-ready-fit", true, space::WINDOW);
    rt.pointer_down(18.0, 110.0);
    rt.pointer_up(18.0, 110.0);
    rt.frame(0.0);
    assert_eq!(controls(&rt), ControlsState::WindowedHidden);
    rt.pointer_down(18.0, 110.0);
    rt.pointer_up(18.0, 110.0);
    rt.frame(0.0);
    assert_eq!(controls(&rt), ControlsState::WindowedVisible);
    focus(&rt);
}

#[test]
fn touch_double_tap_on_background_does_not_toggle_a_third_time() {
    // Same as above for touch: two taps toggle, and the paired double-press
    // is a no-op on the background (it only zooms on an image hit).
    let mut rt = scene_rt("viewer-ready-fit", true, space::WINDOW);
    rt.touch(1, TouchPhase::Started, 18.0, 110.0, 0.0);
    rt.touch(1, TouchPhase::Ended, 18.0, 110.0, 0.05);
    rt.frame(0.0);
    assert_eq!(controls(&rt), ControlsState::WindowedHidden);
    rt.touch(2, TouchPhase::Started, 18.0, 110.0, 0.1);
    rt.touch(2, TouchPhase::Ended, 18.0, 110.0, 0.15);
    rt.frame(0.0);
    assert_eq!(controls(&rt), ControlsState::WindowedVisible);
    focus(&rt);
}

#[test]
fn mouse_double_click_toggles_twice_without_a_third_retoggle() {
    let mut rt = scene_rt("viewer-ready-fit", true, space::WINDOW);
    rt.pointer_down(585.0, 355.0);
    rt.pointer_up(585.0, 355.0);
    rt.frame(0.0);
    assert!(matches!(open_zoom(&rt), ZoomState::Zoomed { .. }), "first click zooms");
    rt.pointer_down(585.0, 355.0);
    rt.pointer_up(585.0, 355.0);
    rt.frame(0.0);
    // The second press toggles back to Fit; the mouse double-press arm must stay
    // silent instead of zooming a third time (the `touch` gate in `bind`).
    assert_eq!(open_zoom(&rt), ZoomState::Fit);
    focus(&rt);
}

#[test]
fn navigation_clamps_two_items_and_hides_unavailable_arrows() {
    let mut rt = scene_rt("viewer-ready-fit", true, space::WINDOW);
    // Timeline update is a real machine event; no session-field writes.
    let items = (1..=2)
        .map(|id| ente_feature_viewer::ViewerItem {
            id,
            title: format!("{id}"),
            creation_time: 0,
            kind: ente_feature_viewer::FileKind::Image,
            width: Some(1600),
            height: Some(1000),
            size_bytes: None,
            thumb: None,
        })
        .collect();
    rt.state.viewer.dispatch(
        0.0,
        ViewerEvent::TimelineUpdated {
            items,
            clear_failed: false,
        },
    );
    rt.invalidate();
    rt.frame(0.0);
    assert!(rt.find("viewer-prev").is_none());
    press(&mut rt, "viewer-next", 0);
    focus(&rt);
    assert!(rt.find("viewer-next").is_none());
    assert_eq!(open(&rt).current_item().id, 2);
    rt.key(KeyEvent::from(Key::Right));
    rt.frame(0.0);
    assert_eq!(open(&rt).current_item().id, 2);
    let item = open(&rt).current_item().clone();
    rt.state.viewer.dispatch(
        0.0,
        ViewerEvent::TimelineUpdated {
            items: vec![item],
            clear_failed: false,
        },
    );
    rt.invalidate();
    rt.frame(0.0);
    assert!(rt.find("viewer-prev").is_none() && rt.find("viewer-next").is_none());
    assert!(rt.find("viewer-counter").is_none());
}

#[test]
fn hidden_variants_and_busy_variants_share_pixels_but_keep_their_behaviour() {
    for (name, status) in [
        ("viewer-backoff", "Preparing download"),
        ("viewer-decrypting", "Decrypting"),
        ("viewer-live-photo", "This file could not be previewed"),
        ("viewer-unknown", "This file could not be previewed"),
    ] {
        let mut rt = scene_rt("viewer-loading", true, space::WINDOW);
        rt.state.viewer = ente_feature_viewer::fixture::scene(name);
        rt.invalidate();
        rt.frame(0.0);
        assert!(
            rt.elements().iter().any(|e| e.text.as_deref() == Some(status)),
            "{name}"
        );
    }
    let mut rt = scene_rt("viewer-auto-hidden", true, space::WINDOW);
    rt.state.viewer = ente_feature_viewer::fixture::scene("viewer-locked-hidden");
    rt.invalidate();
    rt.frame(0.0);
    rt.pointer_move(600.0, 350.0);
    rt.frame(0.0);
    assert_eq!(controls(&rt), ControlsState::FullscreenLockedHidden);
    assert!(rt.find("viewer-close").is_none());
}

#[test]
fn settled_viewer_requests_no_frames_or_periodic_wakes() {
    for scene in ["viewer-ready-fit", "viewer-failed-retry", "viewer-auto-hidden"] {
        let mut rt = scene_rt(scene, true, space::WINDOW);
        for _ in 0..10 {
            rt.frame(1.0);
        }
        for _ in 0..1000 {
            assert!(!rt.frame(0.0), "{scene} still requests frames");
            assert_eq!(rt.wake_deadline(), None, "{scene} armed a runtime wake");
        }
    }
}

#[test]
fn fullscreen_button_and_key_request_the_window() {
    // The toolbar button and F send ToggleFullscreen; the machine flips
    // chrome optimistically and emits SetFullscreen, which `input` forwards
    // to the window via `tx.set_full_screen` (Major r4810264487: chrome must
    // track a real window request, not just machine state).
    let mut rt = scene_rt("viewer-ready-fit", true, space::WINDOW);
    assert!(rt.find("viewer-fullscreen").is_some());
    press(&mut rt, "viewer-fullscreen", 0);
    assert!(controls(&rt).is_fullscreen());
    let mut rt = scene_rt("viewer-ready-fit", true, space::WINDOW);
    rt.key(KeyEvent::from(Key::Text("f".into())));
    rt.frame(0.0);
    assert!(controls(&rt).is_fullscreen());
    focus(&rt);
}

#[test]
fn os_confirmed_fullscreen_updates_the_chrome() {
    // `Runtime::set_full_screen` simulates the OS verdict. A confirmed enter
    // flips windowed chrome to fullscreen; a confirmed exit flips it back —
    // the machine follows the window instead of assuming its request.
    let mut rt = scene_rt("viewer-ready-fit", true, space::WINDOW);
    rt.set_full_screen(true);
    rt.frame(0.0);
    // Pump an input through the view: Up is a no-op at Fit, but the head of
    // `input` reconciles first.
    rt.key(KeyEvent::from(Key::Up));
    rt.frame(0.0);
    assert!(controls(&rt).is_fullscreen());
    rt.set_full_screen(false);
    rt.frame(0.0);
    rt.key(KeyEvent::from(Key::Up));
    rt.frame(0.0);
    assert_eq!(controls(&rt), ControlsState::WindowedVisible);
    focus(&rt);
}

#[test]
fn os_initiated_exit_is_reflected() {
    // The window leaves fullscreen behind the viewer's back (WM/Esc): the
    // next reconciliation follows the OS report instead of keeping the
    // machine's stale fullscreen state.
    let mut rt = scene_rt("viewer-fullscreen", true, space::WINDOW);
    assert!(controls(&rt).is_fullscreen());
    rt.set_full_screen(true);
    rt.frame(0.0);
    rt.set_full_screen(false);
    rt.frame(0.0);
    // Pump an input through the view: Up is a no-op at Fit, but the head of
    // `input` reconciles first.
    rt.key(KeyEvent::from(Key::Up));
    rt.frame(0.0);
    assert_eq!(controls(&rt), ControlsState::WindowedVisible);
    focus(&rt);
}

#[test]
fn opening_into_fullscreen_converges() {
    // The viewer opens while the OS is already fullscreen: the first
    // reconciliation flips the windowed chrome up instead of waiting for a
    // transition that already happened.
    let mut rt = app(&Options {
        fixture: Some(0),
        ..Options::default()
    })
    .headless_runtime(space::WINDOW, Env::new(true, 1.0));
    rt.set_full_screen(true);
    rt.frame(0.0);
    rt.state.viewer_mount = super::ViewerMount::Shown;
    rt.state.viewer.dispatch(
        0.0,
        ViewerEvent::Open {
            source: Source::Engine,
            items: vec![ViewerItem {
                id: 1,
                title: "Full.png".into(),
                creation_time: 0,
                kind: FileKind::Image,
                width: Some(1600),
                height: Some(1000),
                size_bytes: Some(6400000),
                thumb: None,
            }],
            index: 0,
            viewport: Viewport::new(1170.0, 710.0),
            fullscreen: false,
        },
    );
    // Pump until the machine converges with the window (bounded: headless
    // view/input/layout ordering is an implementation detail; what matters
    // is that convergence always happens). Up is a no-op at Fit.
    for _ in 0..10 {
        rt.frame(0.0);
        if controls(&rt).is_fullscreen() {
            break;
        }
        rt.key(KeyEvent::from(Key::Up));
    }
    rt.frame(0.0);
    assert!(controls(&rt).is_fullscreen());
    focus(&rt);
}

#[test]
fn refused_fullscreen_request_reverts() {
    // The request goes out but the OS never confirms: the next reconcile
    // drops the optimistic chrome instead of holding it indefinitely.
    let mut rt = scene_rt("viewer-ready-fit", true, space::WINDOW);
    rt.key(KeyEvent::from(Key::Text("f".into())));
    rt.frame(0.0);
    assert!(controls(&rt).is_fullscreen());
    rt.key(KeyEvent::from(Key::Up));
    rt.frame(0.0);
    assert_eq!(controls(&rt), ControlsState::WindowedVisible);
    focus(&rt);
}

#[test]
fn escape_exits_fullscreen_before_closing() {
    // Official 82415ed FileViewer.tsx:1219-1225: Chromium consumes the first
    // Esc to exit HTML fullscreen while the viewer stays open; only a second
    // Esc closes it.
    let mut rt = scene_rt("viewer-fullscreen", true, space::WINDOW);
    assert!(controls(&rt).is_fullscreen());
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(0.0);
    assert!(rt.state.viewer.state().is_open());
    assert_eq!(controls(&rt), ControlsState::WindowedVisible);
    focus(&rt);
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(0.0);
    assert!(!rt.state.viewer.state().is_open());
    assert_eq!(rt.presented_focus_key(), Some("viewer-closed"));
}

#[test]
fn escape_after_unconfirmed_fullscreen_closes() {
    // F requests fullscreen but the OS never confirms: the next key
    // reconciles first, so Esc reads a windowed window and closes instead of
    // toggling back to a fullscreen the window never entered.
    let mut rt = scene_rt("viewer-ready-fit", true, space::WINDOW);
    rt.key(KeyEvent::from(Key::Text("f".into())));
    rt.frame(0.0);
    assert!(controls(&rt).is_fullscreen());
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(0.0);
    assert!(!rt.state.viewer.state().is_open());
    assert_eq!(rt.presented_focus_key(), Some("viewer-closed"));
}

#[test]
fn declined_key_leaves_unreconciled_state_alone() {
    // I/? and unmapped keys return before any reconcile, so an OS transition
    // they cannot act on neither flips the chrome nor drops a Rebuild: the
    // machine stays exactly as the last accepted input left it, and the next
    // accepted input converges it.
    let mut rt = scene_rt("viewer-ready-fit", true, space::WINDOW);
    rt.set_full_screen(true);
    rt.frame(0.0);
    rt.key(KeyEvent::from(Key::Text("i".into())));
    rt.frame(0.0);
    assert_eq!(controls(&rt), ControlsState::WindowedVisible);
    rt.key(KeyEvent::from(Key::Up));
    rt.frame(0.0);
    assert!(controls(&rt).is_fullscreen());
    focus(&rt);
}

#[test]
fn off_centre_click_pans_about_the_focal_point() {
    // view.rs click(): focal = click - viewport centre; TogglePreset pans by
    // focal * (1 - ratio). viewer-ready-fit is a 1600x1000 image fitted at
    // 0.6175 into the 1170x710 window (preset 1.0); a click right-below centre
    // must pan left-up, pinning both the focal-x sign and the focal-y term.
    let mut rt = scene_rt("viewer-ready-fit", true, space::WINDOW);
    // Inside the image rect [91, 46.25, 988, 617.5], clear of the toolbar/island.
    rt.pointer_down(885.0, 455.0);
    rt.pointer_up(885.0, 455.0);
    rt.frame(0.0);
    let ZoomState::Zoomed { scale, pan_x, pan_y } = open_zoom(&rt) else {
        panic!("off-centre image click must zoom");
    };
    let ratio = 1.0 / (988.0 / 1600.0);
    assert!((scale - 1.0).abs() < 1e-4, "{scale}");
    assert!((pan_x - 300.0 * (1.0 - ratio)).abs() < 1.0, "{pan_x}");
    assert!((pan_y - 100.0 * (1.0 - ratio)).abs() < 1.0, "{pan_y}");
    assert!(pan_x < 0.0 && pan_y < 0.0, "click right-below centre pans left-up");
    focus(&rt);
}

#[test]
fn mismatched_aspect_thumb_lays_out_at_its_own_dims() {
    // data-source-core.ts thumbnailDimensions: the thumb lays out at the
    // full-image dims only when its aspect matches within 0.1 (blur-up),
    // else at its own dims. A square 192x192 thumb on the 1600x1000 image
    // must paint 192x192 centred, not the fitted 988x617.5 full-image rect.
    let mut rt = app(&Options {
        fixture: Some(0),
        ..Options::default()
    })
    .headless_runtime(space::WINDOW, Env::new(true, 1.0));
    let thumb = rune::Pixels::new();
    thumb.set(192, 192, vec![0xAA; 192 * 192 * 4]);
    rt.state.viewer.dispatch(
        0.0,
        ViewerEvent::Open {
            source: Source::Engine,
            items: vec![ViewerItem {
                id: 1,
                title: "Square thumb.png".into(),
                creation_time: 0,
                kind: FileKind::Image,
                width: Some(1600),
                height: Some(1000),
                size_bytes: Some(6400000),
                thumb: Some(thumb),
            }],
            index: 0,
            viewport: Viewport::new(1170.0, 710.0),
            fullscreen: false,
        },
    );
    // Mount the viewer screen (scenes do this via viewer_scenes::set).
    rt.state.viewer_mount = super::ViewerMount::Shown;
    rt.frame(0.0);
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    let Some(([x, y, w, h], _)) = rt.presented("viewer-thumb") else {
        panic!("thumb rect");
    };
    assert!(
        (x - 489.0).abs() < 1.0 && (y - 259.0).abs() < 1.0 && (w - 192.0).abs() < 1.0 && (h - 192.0).abs() < 1.0,
        "thumb rect [{x}, {y}, {w}, {h}]"
    );
}
