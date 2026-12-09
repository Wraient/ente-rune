//! Upload panel scenes: the feature's per-state fixtures (`fixture::SCENES`) mounted over
//! the shell, so `--snap --scene upload-*` renders the real panel.
use super::Scene;

pub fn scenes() -> Vec<Scene> {
    ente_feature_upload::fixture::SCENES
        .iter()
        .map(|&name| {
            let apply: fn(&mut super::State) = match name {
                // U2b's choice sub-phases (U3 registered only U2a's scenes).
                "upload-choosing" => |s| set(s, "upload-choosing"),
                "upload-creating" => |s| set(s, "upload-creating"),
                "upload-create-failed" => |s| set(s, "upload-create-failed"),
                "upload-uploading" => |s| set(s, "upload-uploading"),
                "upload-confirm-stop" => |s| set(s, "upload-confirm-stop"),
                "upload-cancelling" => |s| set(s, "upload-cancelling"),
                "upload-done" => |s| set(s, "upload-done"),
                "upload-done-retry" => |s| set(s, "upload-done-retry"),
                _ => unreachable!("registered upload fixture"),
            };
            (name, apply)
        })
        .collect()
}

fn set(s: &mut super::State, name: &str) {
    s.section = super::Section::Photos;
    s.upload = ente_feature_upload::fixture::scene(name);
}
