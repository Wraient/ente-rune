//! Viewer scenes: fixture viewer states, plus `viewer-open`, which opens from the grid.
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
        .chain([
            ("viewer-fit-texture", fit_texture as fn(&mut super::State)),
            ("viewer-open", open_from_grid),
        ])
        .collect()
}

fn set(s: &mut super::State, name: &str) {
    // The shell mounts the viewer screen once opened and keeps it mounted
    // after close (closed placeholder + focus); the gallery→viewer wiring
    // that will manage this flag lands in PR-2.
    s.viewer_mount = super::ViewerMount::Shown { opener: None };
    s.viewer = ente_feature_viewer::fixture::scene(name);
}

/// The current photo drawn as a broker-owned Fit texture over the loading thumbnail. The scene
/// decodes inline on the frame that lays out the slot, so the snapshot is deterministic; the app
/// runs the same job on the engine runtime.
fn fit_texture(s: &mut super::State) {
    set(s, "viewer-loading");
    let mut host = s.fit.borrow_mut();
    host.spawn = std::rc::Rc::new(|job: ente_feature_viewer::fit::Job| job());
    host.show(ente_feature_viewer::fixture::FIT_FIXTURE.into());
}

/// The viewer opened from the grid through the app's own path: the first poll takes the tile
/// press, opens the viewer over the inert gallery and feeds the Fit host its photo. The decode
/// runs inline on the frame that lays out the slot, so the snapshot is deterministic.
fn open_from_grid(s: &mut super::State) {
    if s.gallery.model.items.is_empty() {
        s.gallery = ente_feature_gallery::Gallery::fixture(600);
    }
    s.fit.borrow_mut().spawn = std::rc::Rc::new(|job: ente_feature_viewer::fit::Job| job());
    if let Some(item) = s.gallery.model.items.first() {
        let id = item.id;
        s.gallery.open(id);
    }
}
