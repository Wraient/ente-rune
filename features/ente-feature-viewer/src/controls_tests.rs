//! Controls tests for the viewer state machine: keyboard map, overlays, zoom and pan,
//! fullscreen auto-hide, timers, and progress mapping. PR-2 service wiring stays
//! ignored until it lands; PR-3a scene/input probes live in the desktop app.

use super::support::*;
use super::*;
use crate::keymap::{KeyInput, Modifiers, ViewerKey};
use crate::slots::DownloadProgress;
use crate::{PanDir, ViewerProgress};

#[test]
fn shortcuts_overlay_blocks_navigation_until_escaped() {
    let (mut state, _) = opened(3, 1);
    let fx = step(&mut state, 0.0, ViewerEvent::OpenShortcuts);
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::Rebuild)));
    let fx = step(&mut state, 0.0, ViewerEvent::Next);
    assert!(fx.is_empty());
    assert_eq!(open_state(&state).index, 1);
    let fx = step(&mut state, 0.0, ViewerEvent::KeyPressed(plain(ViewerKey::Escape)));
    assert!(matches!(open_state(&state).overlay, OverlayState::None));
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::Rebuild)));
    let fx = step(&mut state, 0.0, ViewerEvent::Next);
    assert_eq!(open_state(&state).index, 2);
    assert!(!fx.is_empty());
}

#[test]
fn info_allows_only_alt_arrows_and_escape() {
    let (mut state, _) = opened(3, 1);
    let _ = step(&mut state, 0.0, ViewerEvent::OpenInfo);
    assert!(matches!(open_state(&state).overlay, OverlayState::Info));
    // Plain arrows are swallowed while Info is open (matches `shouldIgnoreKeyboardEvent`).
    let fx = step(&mut state, 0.0, ViewerEvent::KeyPressed(plain(ViewerKey::ArrowRight)));
    assert!(fx.is_empty());
    assert_eq!(open_state(&state).index, 1);
    // Alt+arrows still navigate.
    let fx = step(&mut state, 0.0, ViewerEvent::KeyPressed(alt(ViewerKey::ArrowRight)));
    assert_eq!(open_state(&state).index, 2);
    assert!(!fx.is_empty());
    let _ = step(&mut state, 0.0, ViewerEvent::KeyPressed(plain(ViewerKey::Escape)));
    assert!(matches!(open_state(&state).overlay, OverlayState::None));
}

#[test]
fn keyboard_map_matches_the_official_subset() {
    // (key, modifiers) -> expected action; the S4 subset of the `Shortcuts`
    // rows (FileViewer.tsx:1968-2047) via ente's key dispatch
    // (photoswipe-core.ts:1688-1810).
    // `?` with Shift held still opens shortcuts (it is `?`, not `/`), and the
    // shift branch runs before the alt branch upstream
    // (`photoswipe-core.ts:1710-1711`), so Shift+Alt+`?` helps too — while
    // Alt+`?` without Shift does nothing, like the official alt branch.
    let shifted_question = KeyInput {
        key: ViewerKey::Question,
        mods: Modifiers {
            shift: true,
            ..Modifiers::default()
        },
    };
    let shift_alt_question = KeyInput {
        key: ViewerKey::Question,
        mods: Modifiers {
            shift: true,
            alt: true,
            ..Modifiers::default()
        },
    };
    let cases: Vec<(KeyInput, Option<KeyAction>)> = vec![
        (plain(ViewerKey::Escape), Some(KeyAction::CloseViewer)),
        (plain(ViewerKey::ArrowLeft), Some(KeyAction::Prev)),
        (plain(ViewerKey::ArrowRight), Some(KeyAction::Next)),
        (plain(ViewerKey::ArrowUp), Some(KeyAction::Pan(PanDir::Up))),
        (plain(ViewerKey::ArrowDown), Some(KeyAction::Pan(PanDir::Down))),
        (alt(ViewerKey::ArrowLeft), Some(KeyAction::Prev)),
        (alt(ViewerKey::ArrowRight), Some(KeyAction::Next)),
        (plain(ViewerKey::Z), Some(KeyAction::ToggleZoom)),
        (plain(ViewerKey::H), Some(KeyAction::ToggleControls)),
        (plain(ViewerKey::W), Some(KeyAction::Pan(PanDir::Up))),
        (plain(ViewerKey::A), Some(KeyAction::Pan(PanDir::Left))),
        (plain(ViewerKey::S), Some(KeyAction::Pan(PanDir::Down))),
        (plain(ViewerKey::D), Some(KeyAction::Pan(PanDir::Right))),
        (plain(ViewerKey::I), Some(KeyAction::OpenInfo)),
        (plain(ViewerKey::F), Some(KeyAction::ToggleFullscreen)),
        (plain(ViewerKey::Question), Some(KeyAction::OpenShortcuts)),
        (shifted_question, Some(KeyAction::OpenShortcuts)),
        (shift_alt_question, Some(KeyAction::OpenShortcuts)),
        (alt(ViewerKey::Question), None),
        (
            KeyInput {
                key: ViewerKey::Question,
                mods: Modifiers {
                    ctrl: true,
                    ..Modifiers::default()
                },
            },
            None,
        ),
        (plain(ViewerKey::Other), None),
        // Modified plain keys are not shortcuts (except Alt+arrows and bare `?`).
        (
            KeyInput {
                key: ViewerKey::Z,
                mods: Modifiers {
                    ctrl: true,
                    ..Modifiers::default()
                },
            },
            None,
        ),
        (
            KeyInput {
                key: ViewerKey::I,
                mods: Modifiers {
                    shift: true,
                    ..Modifiers::default()
                },
            },
            None,
        ),
    ];
    for (input, expected) in cases {
        assert_eq!(map_key(OverlayState::None, input), expected);
    }
    // Shortcuts overlay: only Esc works.
    assert_eq!(
        map_key(OverlayState::Shortcuts, plain(ViewerKey::Escape)),
        Some(KeyAction::CloseShortcuts)
    );
    assert_eq!(map_key(OverlayState::Shortcuts, plain(ViewerKey::Z)), None);
    assert_eq!(map_key(OverlayState::Shortcuts, plain(ViewerKey::ArrowUp)), None);
    assert_eq!(map_key(OverlayState::Info, plain(ViewerKey::ArrowUp)), None);
    // Info overlay: Esc closes, Alt+arrows navigate, everything else is ignored.
    assert_eq!(
        map_key(OverlayState::Info, plain(ViewerKey::Escape)),
        Some(KeyAction::CloseInfo)
    );
    assert_eq!(
        map_key(OverlayState::Info, alt(ViewerKey::ArrowLeft)),
        Some(KeyAction::Prev)
    );
    assert_eq!(map_key(OverlayState::Info, plain(ViewerKey::ArrowLeft)), None);
    assert_eq!(map_key(OverlayState::Info, plain(ViewerKey::Z)), None);
}

#[test]
fn zoom_toggle_pan_and_reclamp() {
    // A 3000x4000 photo in the 1170x710 window: fit 0.16, preset min(1, 3x) = 0.48.
    let (mut state, fx) = open_of(vec![big_item(0, 3000, 4000)], 0);
    let attempt = fetch_attempt(&fx, 0);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchReady {
            file_id: 0,
            attempt,
            source: ready_source(0),
        },
    );
    let decode = decode_attempt(&fx, 0);
    let _ = step(
        &mut state,
        0.0,
        ViewerEvent::Decoded {
            file_id: 0,
            attempt: decode,
            result: Ok(fixture_image(3000, 4000)),
        },
    );
    assert!(open_state(&state).is_zoomable());
    let fx = step(&mut state, 0.0, ViewerEvent::ToggleZoom);
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::Rebuild)));
    match &open_state(&state).zoom {
        ZoomState::Zoomed { scale, pan_x, pan_y } => {
            assert!((scale - 0.48).abs() < 1e-6, "preset is 3x fit, got {scale}");
            assert_eq!((*pan_x, *pan_y), (0.0, 0.0));
        }
        ZoomState::Fit => panic!("expected zoomed state"),
    }
    // Small images never upscale via the preset: Z on a 64 px tile is a no-op.
    let (mut small, fx) = opened(1, 0);
    let attempt = fetch_attempt(&fx, 0);
    let _ = drive_current_ready(&mut small, 0.0, 0, attempt);
    let fx = step(&mut small, 0.0, ViewerEvent::ToggleZoom);
    assert!(fx.is_empty());
    assert!(matches!(open_state(&small).zoom, ZoomState::Fit));
    // Panning clamps to the scaled image bounds (1440 px wide at 0.48x).
    let fx = step(&mut state, 0.0, ViewerEvent::PanBy { dx: 10_000.0, dy: 0.0 });
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::Rebuild)));
    match &open_state(&state).zoom {
        ZoomState::Zoomed { pan_x, pan_y, .. } => {
            assert!((pan_x - 226.0).abs() < 1e-3, "pan clamps at the edge, got {pan_x}");
            assert_eq!(*pan_y, 0.0);
        }
        ZoomState::Fit => panic!("expected clamped pan to keep zoom"),
    }
    // Shrinking below fit snaps back to Fit.
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::ZoomBy {
            factor: 0.01,
            focal_x: 0.0,
            focal_y: 0.0,
        },
    );
    assert!(matches!(open_state(&state).zoom, ZoomState::Fit));
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::Rebuild)));
    // Panning at Fit is a no-op.
    let fx = step(&mut state, 0.0, ViewerEvent::PanBy { dx: 80.0, dy: 0.0 });
    assert!(fx.is_empty());
}

#[test]
fn zoom_limit_is_four_times_fit_and_epsilon_is_exact() {
    // A tall still in a short viewport: fit ~= 3e-5, at the 8192 render-axis
    // ceiling so the axis gate lets it through. A fixed 1e-4 tolerance would
    // swallow the whole preset; the exact comparison keeps it.
    let all = vec![big_item(0, 1000, 8192)];
    let (mut state, fx) = open_of(all, 0);
    let attempt = fetch_attempt(&fx, 0);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchReady {
            file_id: 0,
            attempt,
            source: ready_source(0),
        },
    );
    let decode = decode_attempt(&fx, 0);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::Decoded {
            file_id: 0,
            attempt: decode,
            result: Ok(fixture_image(1000, 8192)),
        },
    );
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::PaintFull { .. })));
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::Resized {
            viewport: Viewport::new(1000.0, 70.25),
        },
    );
    let _ = fx;
    let fx = step(&mut state, 0.0, ViewerEvent::ToggleZoom);
    match &open_state(&state).zoom {
        ZoomState::Zoomed { scale, .. } => assert!(*scale > 0.0 && *scale < 1e-3),
        ZoomState::Fit => panic!("tiny-but-distinct preset was swallowed"),
    }
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::Rebuild)));

    // Resizing keeps the active zoom and only corrects pan: at scale 2.0 in a
    // shrunken area (new ceiling 1.0) the scale stays 2.0.
    let (mut state, fx) = open_of(vec![big_item(0, 2000, 2000)], 0);
    let attempt = fetch_attempt(&fx, 0);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchReady {
            file_id: 0,
            attempt,
            source: ready_source(0),
        },
    );
    let decode = decode_attempt(&fx, 0);
    let _ = step(
        &mut state,
        0.0,
        ViewerEvent::Decoded {
            file_id: 0,
            attempt: decode,
            result: Ok(fixture_image(2000, 2000)),
        },
    );
    // Fit 0.5 here (1000x1000 pan area over 2000x2000): gesture ceiling is 2.0.
    let _ = step(
        &mut state,
        0.0,
        ViewerEvent::Resized {
            viewport: Viewport::new(1182.0, 1070.0),
        },
    );
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::ZoomBy {
            factor: 4.0,
            focal_x: 0.0,
            focal_y: 0.0,
        },
    );
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::Rebuild)));
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::Resized {
            viewport: Viewport::new(600.0, 400.0),
        },
    );
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::Rebuild)));
    match &open_state(&state).zoom {
        ZoomState::Zoomed { scale, .. } => assert!((scale - 2.0).abs() < 1e-6, "resize keeps scale, got {scale}"),
        ZoomState::Fit => panic!("resize must not refit an active zoom"),
    }
    // A neutral gesture changes nothing even though clamping would snap to Fit.
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::ZoomBy {
            factor: 1.0,
            focal_x: 0.0,
            focal_y: 0.0,
        },
    );
    assert!(fx.is_empty());
    match &open_state(&state).zoom {
        ZoomState::Zoomed { scale, .. } => assert!((scale - 2.0).abs() < 1e-6),
        ZoomState::Fit => panic!("neutral gesture must not snap to Fit"),
    }

    // A sub-fit preset is a no-op: 5000 px wide at fit 1.0 would select 0.8, which
    // only shrinks the fitted image (upstream quirk; clamped at fit, in the ledger).
    let (mut state, fx) = open_of(vec![big_item(0, 5000, 1000)], 0);
    let attempt = fetch_attempt(&fx, 0);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchReady {
            file_id: 0,
            attempt,
            source: ready_source(0),
        },
    );
    let decode = decode_attempt(&fx, 0);
    let _ = step(
        &mut state,
        0.0,
        ViewerEvent::Decoded {
            file_id: 0,
            attempt: decode,
            result: Ok(fixture_image(5000, 1000)),
        },
    );
    let _ = step(&mut state, 0.0, ViewerEvent::ToggleFullscreen);
    let _ = step(
        &mut state,
        0.0,
        ViewerEvent::Resized {
            viewport: Viewport::new(5000.0, 1000.0),
        },
    );
    assert!(matches!(open_state(&state).zoom, ZoomState::Fit));
    let fx = step(&mut state, 0.0, ViewerEvent::ToggleZoom);
    assert!(fx.is_empty(), "sub-fit preset must not zoom out");
    assert!(matches!(open_state(&state).zoom, ZoomState::Fit));

    // A resize that lands exactly on the active scale normalizes to Fit, so the
    // next Z press selects the preset instead of just renaming the same scale.
    let (mut state, fx) = open_of(vec![big_item(0, 2000, 2000)], 0);
    let attempt = fetch_attempt(&fx, 0);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchReady {
            file_id: 0,
            attempt,
            source: ready_source(0),
        },
    );
    let decode = decode_attempt(&fx, 0);
    let _ = step(
        &mut state,
        0.0,
        ViewerEvent::Decoded {
            file_id: 0,
            attempt: decode,
            result: Ok(fixture_image(2000, 2000)),
        },
    );
    let _ = step(
        &mut state,
        0.0,
        ViewerEvent::Resized {
            viewport: Viewport::new(1182.0, 1070.0),
        },
    );
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::ZoomBy {
            factor: 2.0,
            focal_x: 0.0,
            focal_y: 0.0,
        },
    );
    assert!(matches!(open_state(&state).zoom, ZoomState::Zoomed { .. }));
    let _ = fx;
    // Pan area 2000x2000 makes fit exactly 1.0, the active scale: normalize to Fit.
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::Resized {
            viewport: Viewport::new(2182.0, 2070.0),
        },
    );
    assert!(matches!(open_state(&state).zoom, ZoomState::Fit));
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::Rebuild)));

    // Continuous gestures stop at 4x fit (1.0 here), not at an absolute 4.0.
    let (mut state, fx) = open_of(vec![big_item(0, 4000, 4000)], 0);
    let attempt = fetch_attempt(&fx, 0);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchReady {
            file_id: 0,
            attempt,
            source: ready_source(0),
        },
    );
    let decode = decode_attempt(&fx, 0);
    let _ = step(
        &mut state,
        0.0,
        ViewerEvent::Decoded {
            file_id: 0,
            attempt: decode,
            result: Ok(fixture_image(4000, 4000)),
        },
    );
    // Resize so fit is exactly 0.25: pan area 1000x1000 over a 4000x4000 image.
    let _ = step(
        &mut state,
        0.0,
        ViewerEvent::Resized {
            viewport: Viewport::new(1182.0, 1070.0),
        },
    );
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::ZoomBy {
            factor: 8.0,
            focal_x: 0.0,
            focal_y: 0.0,
        },
    );
    match &open_state(&state).zoom {
        ZoomState::Zoomed { scale, .. } => assert_eq!(*scale, 1.0),
        ZoomState::Fit => panic!("expected a zoomed state at the 4x-fit limit"),
    }
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::Rebuild)));
}

#[test]
fn zero_area_resize_keeps_zoom_and_out_of_range_gestures() {
    let (mut state, fx) = open_of(vec![big_item(0, 2000, 2000)], 0);
    let attempt = fetch_attempt(&fx, 0);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchReady {
            file_id: 0,
            attempt,
            source: ready_source(0),
        },
    );
    let decode = decode_attempt(&fx, 0);
    let _ = step(
        &mut state,
        0.0,
        ViewerEvent::Decoded {
            file_id: 0,
            attempt: decode,
            result: Ok(fixture_image(2000, 2000)),
        },
    );
    let _ = step(
        &mut state,
        0.0,
        ViewerEvent::Resized {
            viewport: Viewport::new(1182.0, 1070.0),
        },
    );
    let _ = step(
        &mut state,
        0.0,
        ViewerEvent::ZoomBy {
            factor: 4.0,
            focal_x: 0.0,
            focal_y: 0.0,
        },
    );
    // A zero-size window mid-resize keeps the zoom for the restore that follows.
    let _ = step(
        &mut state,
        1.0,
        ViewerEvent::Resized {
            viewport: Viewport::new(0.0, 0.0),
        },
    );
    match &open_state(&state).zoom {
        ZoomState::Zoomed { scale, .. } => assert!((scale - 2.0).abs() < 1e-6),
        ZoomState::Fit => panic!("zero-area resize must not collapse zoom"),
    }
    let fx = step(
        &mut state,
        2.0,
        ViewerEvent::Resized {
            viewport: Viewport::new(600.0, 400.0),
        },
    );
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::Rebuild)));
    // Scale 2.0 is above the new ceiling 1.0: zooming further out is ignored, while
    // zooming back toward range lands on the bound.
    let fx = step(
        &mut state,
        2.0,
        ViewerEvent::ZoomBy {
            factor: 1.01,
            focal_x: 0.0,
            focal_y: 0.0,
        },
    );
    assert!(fx.is_empty());
    match &open_state(&state).zoom {
        ZoomState::Zoomed { scale, .. } => assert!((scale - 2.0).abs() < 1e-6),
        ZoomState::Fit => panic!("ignored gesture must not move zoom"),
    }
    let fx = step(
        &mut state,
        2.0,
        ViewerEvent::ZoomBy {
            factor: 0.5,
            focal_x: 0.0,
            focal_y: 0.0,
        },
    );
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::Rebuild)));
    match &open_state(&state).zoom {
        ZoomState::Zoomed { scale, .. } => assert!((scale - 1.0).abs() < 1e-6),
        ZoomState::Fit => panic!("expected zoom back at the ceiling"),
    }
}

#[test]
fn fullscreen_toggles_and_auto_hides() {
    let (mut state, _) = opened(1, 0);
    let fx = step(&mut state, 0.0, ViewerEvent::ToggleFullscreen);
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::SetFullscreen(true))));
    assert!(open_state(&state).controls.is_fullscreen());
    assert!(has_wake_at(&fx));
    // Moving the pointer re-arms the hide deadline.
    let fx = step(&mut state, 1.0, ViewerEvent::PointerMoved);
    assert!(has_wake_at(&fx));
    // Past the 3 s deadline the controls hide; another pointer move reveals them.
    let (_, timer) = wake_armed(&fx);
    let fx = step(&mut state, 1.0 + 3.001, ViewerEvent::Wake { timer });
    assert!(!open_state(&state).controls.is_visible());
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::Rebuild)));
    // A stale timer id is fully silent: no hide, no re-arm, no work.
    let fx = step(&mut state, 4.0, ViewerEvent::Wake { timer: timer + 999 });
    assert!(fx.is_empty());
    let fx = step(&mut state, 4.1, ViewerEvent::PointerMoved);
    assert!(open_state(&state).controls.is_visible());
    assert!(has_wake_at(&fx));
    // `H` in fullscreen locks hidden against pointer moves; `H` again reveals.
    let _ = step(&mut state, 4.2, ViewerEvent::ToggleControls);
    assert!(!open_state(&state).controls.is_visible());
    let fx = step(&mut state, 4.3, ViewerEvent::PointerMoved);
    assert!(fx.is_empty());
    assert!(!open_state(&state).controls.is_visible());
}

#[test]
fn progress_mapping_covers_download_lifecycle() {
    assert_eq!(
        crate::slots::progress_view(DownloadProgress::Preparing),
        ViewerProgress::Preparing
    );
    assert_eq!(
        crate::slots::progress_view(DownloadProgress::Downloading {
            loaded: 0,
            total: Some(100)
        }),
        ViewerProgress::Preparing
    );
    assert_eq!(
        crate::slots::progress_view(DownloadProgress::Downloading {
            loaded: 0,
            total: Some(0)
        }),
        ViewerProgress::Preparing
    );
    assert_eq!(
        crate::slots::progress_view(DownloadProgress::Downloading { loaded: 0, total: None }),
        ViewerProgress::Preparing
    );
    assert_eq!(
        crate::slots::progress_view(DownloadProgress::Downloading {
            loaded: 50,
            total: Some(100)
        }),
        ViewerProgress::Downloading {
            loaded: 50,
            total: Some(100),
            percentage: Some(50)
        }
    );
    assert_eq!(
        crate::slots::progress_view(DownloadProgress::Downloading {
            loaded: 100,
            total: Some(100)
        }),
        ViewerProgress::Decrypting
    );
    assert_eq!(
        crate::slots::progress_view(DownloadProgress::Downloading { loaded: 7, total: None }),
        ViewerProgress::Downloading {
            loaded: 7,
            total: None,
            percentage: None
        }
    );
    assert_eq!(
        crate::slots::progress_view(DownloadProgress::Decrypting),
        ViewerProgress::Decrypting
    );
}

#[test]
fn fetch_progress_rebuilds_only_when_the_visible_progress_changes() {
    // Progress redraws compare the mapped view, not the raw bytes: zero-byte
    // arrivals still show preparing, and a complete download already shows
    // decrypting, so neither spends a frame.
    let (mut state, fx) = opened(1, 0);
    let a0 = fetch_attempt(&fx, 0);
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchProgress {
            file_id: 0,
            attempt: a0,
            progress: DownloadProgress::Downloading {
                loaded: 0,
                total: Some(100),
            },
        },
    );
    assert!(fx.is_empty(), "still preparing: no redraw");
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchProgress {
            file_id: 0,
            attempt: a0,
            progress: DownloadProgress::Downloading {
                loaded: 50,
                total: Some(100),
            },
        },
    );
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::Rebuild)));
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchProgress {
            file_id: 0,
            attempt: a0,
            progress: DownloadProgress::Decrypting,
        },
    );
    assert!(fx.iter().any(|e| matches!(e, ViewerEffect::Rebuild)));
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::FetchProgress {
            file_id: 0,
            attempt: a0,
            progress: DownloadProgress::Downloading {
                loaded: 100,
                total: Some(100),
            },
        },
    );
    assert!(fx.is_empty(), "already decrypting: no redraw");
}

#[test]
fn short_window_reports_zoom_unavailable() {
    // A 500x60 windowed window: the 70 pt vertical island padding eats all usable
    // height, so the zoom execution path rejects the image — availability must
    // agree instead of arming a zoom that cannot run. A normal window restores it.
    let (mut state, fx) = opened(1, 0);
    let a0 = fetch_attempt(&fx, 0);
    let _ = drive_current_ready(&mut state, 0.0, 0, a0);
    assert!(open_state(&state).is_zoomable());
    let _ = step(
        &mut state,
        0.0,
        ViewerEvent::Resized {
            viewport: Viewport::new(500.0, 60.0),
        },
    );
    assert!(!open_state(&state).is_zoomable());
    let fx = step(&mut state, 0.0, ViewerEvent::ToggleZoom);
    assert!(fx.is_empty());
    let _ = step(&mut state, 0.0, ViewerEvent::Resized { viewport: viewport() });
    assert!(open_state(&state).is_zoomable());
}

#[test]
#[ignore = "PR-2: services binding ViewerEffect to the ente-sync engine and decode pool"]
fn pr2_services_bind_viewer_effects() {
    panic!("PR-2 has not landed: no services bind ViewerEffect yet");
}

#[test]
fn background_tap_never_creates_the_fullscreen_visibility_lock() {
    let mut state = ViewerState::new();
    assert!(step(&mut state, 0.0, ViewerEvent::TapBackground).is_empty());
    let (mut state, _) = opened(3, 0);
    step(&mut state, 0.0, ViewerEvent::TapBackground);
    assert_eq!(open_state(&state).controls, ControlsState::WindowedHidden);
    step(&mut state, 0.0, ViewerEvent::TapBackground);
    assert_eq!(open_state(&state).controls, ControlsState::WindowedVisible);
    step(&mut state, 0.0, ViewerEvent::ToggleFullscreen);
    let effects = step(&mut state, 1.0, ViewerEvent::TapBackground);
    assert_eq!(open_state(&state).controls, ControlsState::FullscreenAutoHidden);
    assert!(effects.iter().any(|fx| matches!(fx, ViewerEffect::CancelWake { .. })));
    step(&mut state, 1.5, ViewerEvent::TapBackground);
    assert!(open_state(&state).controls.is_visible());
    step(&mut state, 1.5, ViewerEvent::TapBackground);
    step(&mut state, 2.0, ViewerEvent::PointerMoved);
    assert_eq!(
        open_state(&state).controls,
        ControlsState::FullscreenVisible { hide_at: 5.0 }
    );
    step(&mut state, 2.0, ViewerEvent::ToggleControls);
    assert_eq!(open_state(&state).controls, ControlsState::FullscreenLockedHidden);
    step(&mut state, 2.0, ViewerEvent::TapBackground);
    assert!(open_state(&state).controls.is_visible());
    step(&mut state, 2.0, ViewerEvent::OpenInfo);
    assert!(step(&mut state, 2.0, ViewerEvent::TapBackground).is_empty());
    step(&mut state, 2.0, ViewerEvent::CloseInfo);
    step(&mut state, 2.0, ViewerEvent::OpenShortcuts);
    assert!(step(&mut state, 2.0, ViewerEvent::TapBackground).is_empty());
}
