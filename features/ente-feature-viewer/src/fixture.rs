//! Offline viewer scenes. Synthetic pixels and tagged answers enter through dispatch/step;
//! no direct session writes, workers, file reads, network, or armed OS timers.
use crate::view::ViewerView;
use crate::*;
use rune::Pixels;

/// Decoded photo for the Fit texture scene (1200×750 JPEG, generated, no third-party content).
pub const FIT_FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/fit.jpg");

pub const SCENES: &[&str] = &[
    "viewer-loading",
    "viewer-progress",
    "viewer-progress-unknown",
    "viewer-decoding",
    "viewer-ready-fit",
    "viewer-ready-zoomed",
    "viewer-controls-hidden",
    "viewer-fullscreen",
    "viewer-auto-hidden",
    "viewer-failed-retry",
    "viewer-failed-permanent",
    "viewer-unsupported",
    "viewer-narrow",
    "viewer-shortcuts",
    "viewer-more-menu",
];

pub fn scene(name: &str) -> ViewerView {
    let mut v = ViewerView::default();
    let kind = match name {
        "viewer-unsupported" => FileKind::Video,
        "viewer-live-photo" => FileKind::LivePhoto,
        "viewer-unknown" => FileKind::Unknown,
        _ => FileKind::Image,
    };
    v.dispatch(
        0.0,
        ViewerEvent::Open {
            source: Source::Engine,
            items: (1..=3)
                .map(|id| ViewerItem {
                    id,
                    title: format!("Synthetic {id}.png"),
                    creation_time: 0,
                    kind,
                    width: Some(1600),
                    height: Some(1000),
                    size_bytes: Some(6400000),
                    // data-source-core.ts:240-255: the thumbnail stays visible while
                    // full-size loads; non-images never reach the thumb branch.
                    thumb: (kind == FileKind::Image).then(grid_thumb),
                })
                .collect(),
            index: 0,
            viewport: Viewport::new(1170.0, 710.0),
            fullscreen: false,
        },
    );
    if kind != FileKind::Image {
        return v;
    }
    let Some(attempt) = attempt_of(&v) else {
        return v;
    };
    match name {
        "viewer-loading" => return v,
        "viewer-progress" | "viewer-progress-unknown" | "viewer-decrypting" => {
            v.dispatch(
                0.0,
                ViewerEvent::FetchProgress {
                    file_id: 1,
                    attempt,
                    progress: if name == "viewer-decrypting" {
                        DownloadProgress::Decrypting
                    } else {
                        DownloadProgress::Downloading {
                            loaded: 420000,
                            total: (name == "viewer-progress").then_some(1000000),
                        }
                    },
                },
            );
            return v;
        }
        "viewer-backoff" => {
            v.dispatch(
                0.0,
                ViewerEvent::FetchFailed {
                    file_id: 1,
                    attempt,
                    failure: FetchFailure::Transient("Offline fixture".into()),
                },
            );
            return v;
        }
        "viewer-failed-permanent" => {
            v.dispatch(
                0.0,
                ViewerEvent::FetchFailed {
                    file_id: 1,
                    attempt,
                    failure: FetchFailure::Permanent("Unavailable fixture".into()),
                },
            );
            return v;
        }
        "viewer-failed-retry" => {
            for n in 0..MAX_ATTEMPTS {
                if let Some(attempt) = attempt_of(&v) {
                    v.dispatch(
                        f64::from(n),
                        ViewerEvent::FetchFailed {
                            file_id: 1,
                            attempt,
                            failure: FetchFailure::Transient("Offline fixture".into()),
                        },
                    );
                    if let ViewerState::Open(open) = v.state()
                        && let WakeTracker::Armed { deadline, timer } = open.wake
                    {
                        v.dispatch(deadline, ViewerEvent::Wake { timer });
                    }
                }
            }
            return v;
        }
        _ => {}
    }
    v.dispatch(
        0.0,
        ViewerEvent::FetchReady {
            file_id: 1,
            attempt,
            source: FullSource::Synthetic { seed: 1 },
        },
    );
    if name == "viewer-decoding" {
        return v;
    }
    let Some(attempt) = attempt_of(&v) else {
        return v;
    };
    let pixels = (0..1000)
        .flat_map(|y| {
            (0..1600).flat_map(move |x| {
                // A visibly asymmetric landscape, so pan/focal-point mistakes show in snapshots.
                let disc = (x - 1100_i32).pow(2) + (y - 320_i32).pow(2) < 170_i32.pow(2);
                if disc {
                    [246, 190, 85, 255]
                } else {
                    [(30 + x / 12) as u8, (40 + y / 6) as u8, 125, 255]
                }
            })
        })
        .collect();
    let fx = v.dispatch(
        0.0,
        ViewerEvent::Decoded {
            file_id: 1,
            attempt,
            result: Ok(DecodedImage {
                rgba: ente_media::Rgba {
                    width: 1600,
                    height: 1000,
                    pixels,
                },
                exif: None,
            }),
        },
    );
    // Stand-in host for the Resample effect: the real host runs the downscale
    // on a blocking worker; fixtures answer synchronously. Fixture images are
    // always fittable, so this never fires today — it keeps the protocol
    // honest if one grows.
    for effect in fx {
        if let ViewerEffect::Resample {
            file_id,
            attempt,
            decoded,
            max_side,
        } = effect
        {
            let rgba = crate::reconcile::downscale_to_limit(decoded.rgba, max_side);
            v.dispatch(
                0.0,
                ViewerEvent::Decoded {
                    file_id,
                    attempt,
                    result: Ok(DecodedImage {
                        rgba,
                        exif: decoded.exif,
                    }),
                },
            );
        }
    }
    match name {
        "viewer-ready-zoomed" => {
            v.dispatch(0.0, ViewerEvent::ToggleZoom);
            v.dispatch(0.0, ViewerEvent::PanBy { dx: -150.0, dy: 80.0 });
        }
        "viewer-controls-hidden" => {
            v.dispatch(0.0, ViewerEvent::ToggleControls);
        }
        "viewer-shortcuts" => {
            v.dispatch(0.0, ViewerEvent::OpenShortcuts);
        }
        "viewer-more-menu" => {
            v.dispatch(0.0, ViewerEvent::OpenMoreMenu);
        }
        "viewer-fullscreen" | "viewer-auto-hidden" | "viewer-locked-hidden" => {
            // Fixture-declared fullscreen: no window stands behind the scene,
            // so the sync machine assumes it instead of following OS reports
            // (which would revert the chrome on the first input).
            v.assume_window_fullscreen();
            v.dispatch(0.0, ViewerEvent::ToggleFullscreen);
            if name == "viewer-auto-hidden" {
                if let ViewerState::Open(open) = v.state()
                    && let WakeTracker::Armed { deadline, timer } = open.wake
                {
                    v.dispatch(deadline, ViewerEvent::Wake { timer });
                }
            } else if name == "viewer-locked-hidden" {
                v.dispatch(0.0, ViewerEvent::ToggleControls);
            }
        }
        _ => {}
    }
    v
}

fn attempt_of(v: &ViewerView) -> Option<u64> {
    let ViewerState::Open(open) = v.state() else {
        return None;
    };
    match &open.current_slot()?.state {
        SlotState::Fetching { attempt, .. } | SlotState::Decoding { attempt, .. } => Some(*attempt),
        _ => None,
    }
}

/// Coarse echo of the synthetic full image, standing in for the grid thumbnail
/// the engine hands the viewer per timeline file.
fn grid_thumb() -> Pixels {
    const W: u32 = 192;
    const H: u32 = 120;
    let rgba = (0..H)
        .flat_map(|y| {
            (0..W).flat_map(move |x| {
                let (xx, yy) = (x * 1600 / W, y * 1000 / H);
                let disc = (xx as i32 - 1100).pow(2) + (yy as i32 - 320).pow(2) < 170_i32.pow(2);
                if disc {
                    [246, 190, 85, 255]
                } else {
                    [(30 + xx / 12) as u8, (40 + yy / 6) as u8, 125, 255]
                }
            })
        })
        .collect();
    let out = Pixels::new();
    out.set(W, H, rgba);
    out
}
