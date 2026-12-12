//! PNG dump harness split out of `view_tests` for the 800-line file cap: one headless
//! `--snap` run per scene, for manual review. Ignored by default; run with
//! `cargo test -p ente-feature-trash -- --ignored dump_scene_pngs`.

#![forbid(unsafe_code)]

use ente_ui::tokens::{Palette, space};
use rune::{App, AppSpec};

use crate::fixture;
use crate::view::{ArchiveScreen, TrashScreen, archive_view, trash_view};

static NEXT_DUMP: std::sync::Mutex<Option<(bool, &'static str)>> = std::sync::Mutex::new(None);

struct DumpHarness {
    trash: TrashScreen,
    archive: ArchiveScreen,
    is_trash: bool,
}

fn dump_init() -> DumpHarness {
    let next = NEXT_DUMP.lock().ok().and_then(|mut slot| slot.take());
    let (is_trash, name) = next.unwrap_or((true, "trash"));
    if is_trash {
        DumpHarness {
            trash: fixture::trash_scene(name),
            archive: fixture::archive_scene("archive"),
            is_trash,
        }
    } else {
        DumpHarness {
            trash: fixture::trash_scene("trash"),
            archive: fixture::archive_scene(name),
            is_trash,
        }
    }
}

fn dump_view(h: &DumpHarness, cx: &mut rune::Cx<DumpHarness>) -> rune::El {
    let p = Palette::for_dark(cx.system_dark());
    if h.is_trash {
        trash_view(
            &h.trash,
            &p,
            |h: &DumpHarness| &h.trash,
            |h: &mut DumpHarness| &mut h.trash,
        )
    } else {
        archive_view(
            &h.archive,
            &p,
            |h: &DumpHarness| &h.archive,
            |h: &mut DumpHarness| &mut h.archive,
        )
    }
}

#[test]
#[ignore = "renders scene PNGs under /tmp/ente-trash-scenes for manual review"]
fn dump_scene_pngs() {
    let dir = std::path::PathBuf::from("/tmp/ente-trash-scenes");
    let _ = std::fs::create_dir_all(&dir);
    // A light pass over the four scenes a reviewer compares across appearances.
    let lights = ["trash", "trash-selected", "archive", "trash-empty"];
    for (name, is_trash) in fixture::all_scenes() {
        if let Ok(mut slot) = NEXT_DUMP.lock() {
            *slot = Some((is_trash, name));
        }
        let spec = AppSpec::new("Trash scenes", space::WINDOW, dump_init, dump_view);
        let out = dir.join(format!("{name}.png"));
        rune::tooling::headless(
            App::new(spec),
            rune::tooling::Args::parse_from(vec![
                "dump".to_owned(),
                "--snap".to_owned(),
                out.to_string_lossy().into_owned(),
            ]),
        );
        assert!(out.exists(), "snap wrote {out:?}");
    }
    for name in lights {
        let is_trash = !name.starts_with("archive");
        if let Ok(mut slot) = NEXT_DUMP.lock() {
            *slot = Some((is_trash, name));
        }
        let spec = AppSpec::new("Trash scenes", space::WINDOW, dump_init, dump_view);
        let out = dir.join(format!("{name}-light.png"));
        rune::tooling::headless(
            App::new(spec),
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
        if self.is_trash {
            self.trash.thumb(id)
        } else {
            self.archive.thumb(id)
        }
    }
}
