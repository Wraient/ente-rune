//! Headless view-helper probes moved out of `view.rs` (file-size cap).

#[cfg(test)]
mod tests {
    use super::super::*;

    #[test]
    fn close_and_replacement_release_painted_pixel_owners() {
        for replace in [false, true] {
            let mut v = crate::fixture::scene("viewer-ready-fit");
            assert_eq!(v.painted.len(), 1);
            let weak = Arc::downgrade(&v.painted[0].source);
            let event = if replace {
                ViewerEvent::Open {
                    source: crate::Source::Engine,
                    items: vec![],
                    index: 0,
                    viewport: Viewport::new(1170.0, 710.0),
                    fullscreen: false,
                }
            } else {
                ViewerEvent::Close
            };
            v.dispatch(0.0, event);
            assert!(v.painted.is_empty());
            assert!(weak.upgrade().is_none(), "a retired pixel source is still retained");
        }
        let mut v = crate::fixture::scene("viewer-ready-fit");
        let previous_tree_handle = v.painted[0].clone();
        v.dispatch(0.0, ViewerEvent::Close);
        assert_eq!(
            previous_tree_handle.size(),
            (0, 0),
            "retired bytes must not wait for Rune's next commit"
        );
        let mut v = crate::fixture::scene("viewer-ready-fit");
        let weak = Arc::downgrade(&v.painted[0].source);
        v.dispatch(
            0.0,
            ViewerEvent::TimelineUpdated {
                items: vec![crate::ViewerItem {
                    id: 42,
                    title: "Replacement".into(),
                    creation_time: 0,
                    kind: crate::FileKind::Image,
                    width: Some(1600),
                    height: Some(1000),
                    size_bytes: None,
                    thumb: None,
                }],
                clear_failed: false,
            },
        );
        assert!(v.state.is_open());
        assert!(v.painted.is_empty());
        assert!(weak.upgrade().is_none(), "timeline retirement kept pixels");
    }
}

#[cfg(test)]
mod forward_tests {
    use super::super::*;

    fn set(fullscreen: bool) -> ViewerEffect {
        ViewerEffect::SetFullscreen(fullscreen)
    }

    #[test]
    fn fullscreen_request_takes_the_last_window_word() {
        assert_eq!(fullscreen_request(&[]), None);
        assert_eq!(fullscreen_request(&[set(true)]), Some(true));
        assert_eq!(
            fullscreen_request(&[set(true), ViewerEffect::Rebuild, set(false)]),
            Some(false)
        );
        assert_eq!(fullscreen_request(&[ViewerEffect::Rebuild]), None);
    }
}

#[cfg(test)]
mod zoom_gate_tests {
    use super::super::*;
    use crate::slots::SlotState;

    /// M11: removing the over-limit conjunct must fail this test. The
    /// call-site deletion (always show the button) is headless-unobservable:
    /// no public path constructs an over-limit Ready slide, so only the
    /// predicate itself is pinned here.
    #[test]
    fn zoom_button_hides_on_unpaintable_slides() {
        let mut v = crate::fixture::scene("viewer-ready-fit");
        let ViewerState::Open(ref mut open) = v.state else {
            panic!("fixture must open");
        };
        // Paintable and zoomable: the button shows.
        assert!(zoom_button_visible(open, 8192));
        // Same slide past the texture limit: the view shows only the
        // thumbnail placeholder, so the button hides.
        let id = open.current_item().id;
        let Some(slot) = open.slots.iter_mut().find(|s| s.file_id == id) else {
            panic!("no slot for the current file");
        };
        slot.state = SlotState::Ready {
            width: 9000,
            height: 100,
            bytes: 9000 * 100 * 4,
            exif: None,
        };
        assert!(!zoom_button_visible(&*open, 8192));
        // At exactly the limit the slide is paintable again.
        let Some(slot) = open.slots.iter_mut().find(|s| s.file_id == id) else {
            panic!("no slot for the current file");
        };
        slot.state = SlotState::Ready {
            width: 8192,
            height: 100,
            bytes: 8192 * 100 * 4,
            exif: None,
        };
        assert!(zoom_button_visible(&*open, 8192));
    }

    #[test]
    fn dims_over_limit_checks_both_axes() {
        assert!(!dims_over_limit(Some((8192, 100)), 8192));
        assert!(!dims_over_limit(Some((100, 8192)), 8192));
        assert!(dims_over_limit(Some((8193, 100)), 8192));
        assert!(dims_over_limit(Some((100, 8193)), 8192));
        assert!(!dims_over_limit(None, 8192));
    }
}
