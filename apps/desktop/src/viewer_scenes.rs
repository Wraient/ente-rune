//! Viewer scenes compose the fixture feature; the live gallery/engine is not connected.
use super::Scene;

pub fn scenes() -> Vec<Scene> {
    ente_feature_viewer::fixture::SCENES
        .iter()
        .map(|&name| {
            let apply: fn(&mut super::State) = match name {
                "viewer-loading" => |s| set(s, "viewer-loading"),
                "viewer-progress" => |s| set(s, "viewer-progress"),
                "viewer-progress-unknown" => |s| set(s, "viewer-progress-unknown"),
                "viewer-decoding" => |s| set(s, "viewer-decoding"),
                "viewer-ready-fit" => |s| set(s, "viewer-ready-fit"),
                "viewer-ready-zoomed" => |s| set(s, "viewer-ready-zoomed"),
                "viewer-controls-hidden" => |s| set(s, "viewer-controls-hidden"),
                "viewer-fullscreen" => |s| set(s, "viewer-fullscreen"),
                "viewer-auto-hidden" => |s| set(s, "viewer-auto-hidden"),
                "viewer-failed-retry" => |s| set(s, "viewer-failed-retry"),
                "viewer-failed-permanent" => |s| set(s, "viewer-failed-permanent"),
                "viewer-unsupported" => |s| set(s, "viewer-unsupported"),
                "viewer-narrow" => |s| set(s, "viewer-narrow"),
                "viewer-shortcuts" => |s| set(s, "viewer-shortcuts"),
                "viewer-more-menu" => |s| set(s, "viewer-more-menu"),
                _ => unreachable!("registered viewer fixture"),
            };
            (name, apply)
        })
        .collect()
}

fn set(s: &mut super::State, name: &str) {
    // The shell mounts the viewer screen once opened and keeps it mounted
    // after close (closed placeholder + focus); the gallery→viewer wiring
    // that will manage this flag lands in PR-2.
    s.viewer_mount = super::ViewerMount::Shown;
    s.viewer = ente_feature_viewer::fixture::scene(name);
}
