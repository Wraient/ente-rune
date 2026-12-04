//! Exercise the actual named scene, including its poll-delivered focus request.
use super::*;
use rune::Env;

#[test]
fn scrubber_focus_scene_focuses_the_mounted_slider_without_hover() {
    for dark in [false, true] {
        let mut rt = app(&Options {
            rune: vec![
                "--scene".into(),
                "gallery-scrubber-focus".into(),
                "--snap".into(),
                "out.png".into(),
            ],
            ..Options::default()
        })
        .headless_runtime(space::WINDOW, Env::new(dark, 1.0));
        let (_, apply) = spec()
            .scenes
            .iter()
            .find(|(name, _)| *name == "gallery-scrubber-focus")
            .unwrap();
        apply(&mut rt.state);
        for _ in 0..1000 {
            rt.frame(1.0 / 60.0);
            if rt.state.gallery.settled() && !rt.animating {
                break;
            }
        }
        assert!(
            rt.state.gallery.settled() && !rt.animating,
            "scene settles before capture"
        );
        let elements = rt.elements();
        assert!(
            elements
                .iter()
                .any(|e| e.key.as_deref() == Some("scrubber-thumb") && e.focused),
            "scene must focus the actual slider before capture"
        );
        assert!(rt.find("scrubber-pill").is_some(), "keyboard focus displays its month");
        rt.update(|_, tx| tx.blur());
        rt.frame(1.0 / 60.0);
        assert!(
            rt.find("scrubber-pill").is_none(),
            "scene has no pointer preview after blur"
        );
    }
}
