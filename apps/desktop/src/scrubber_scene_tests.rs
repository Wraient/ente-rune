//! Exercise the actual named scene, including its poll-delivered focus request.
use super::*;
use rune::Env;

#[test]
fn scrubber_focus_scene_focuses_the_mounted_slider_without_hover() {
    for dark in [false, true] {
        // A manual decoder keeps the settle deterministic: the scene must never wait on
        // background decode threads (no settled waits on real threads in tests).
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
        .headless_runtime(space::WINDOW, Env::new(dark, 1.0));
        let (_, apply) = spec()
            .scenes
            .iter()
            .find(|(name, _)| *name == "gallery-scrubber-focus")
            .unwrap();
        apply(&mut rt.state);
        rt.frame(0.0);
        for _ in 0..1000 {
            rt.frame(1.0 / 60.0);
            if rt.state.gallery.drive_decodes() > 0 {
                continue;
            }
            if rt.state.gallery.settled() && !rt.animating && !rt.state.gallery.scroll.scene_settling() {
                break;
            }
        }
        assert!(
            rt.state.gallery.settled() && !rt.animating && !rt.state.gallery.scroll.scene_settling(),
            "scene settles before capture (including the opacity tween): {:?}",
            rt.state.gallery.stats()
        );
        let elements = rt.elements();
        let thumb = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("scrubber-thumb"))
            .expect("scrubber-thumb mounted");
        assert!(thumb.focused, "scene must focus the actual slider before capture");
        let pill = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("scrubber-pill"))
            .expect("keyboard focus displays its month");
        let thumb_centre = thumb.rect[1] + thumb.rect[3] / 2.0;
        let pill_centre = pill.rect[1] + pill.rect[3] / 2.0;
        assert!(
            (pill_centre - thumb_centre).abs() < 1.0,
            "focused pill sits beside the focused thumb: {pill_centre} vs {thumb_centre}"
        );
        rt.update(|_, tx| tx.blur());
        rt.frame(1.0 / 60.0);
        assert!(
            rt.find("scrubber-pill").is_none(),
            "scene has no pointer preview after blur"
        );
    }
}
