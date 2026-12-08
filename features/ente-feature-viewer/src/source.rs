//! Which file the Fit host shows (viewer slice 3c-1).
//!
//! The viewer machine names the current file; this machine fetches that one file's plaintext
//! and hands its path to the Fit host, closing the host when the viewer closes or moves to a
//! file the Fit path cannot draw (videos, live photos; PLAN D8). Fetch answers carry the file
//! they answer, and an answer for a file this state no longer waits on changes nothing.
//!
//! Slice 3c-1 fetches the current file only, through the engine's single-file
//! `RequestFullFile` (the gallery-to-viewer journey photoswipe opens on,
//! web/packages/gallery/components/viewer/FileViewer.tsx at ente 82415edd). Neighbour prefetch and
//! the leased, attempt-tagged `ViewerCommand::Fetch` path are slice 3c-2.
use std::path::PathBuf;

/// The file the Fit host is fed from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SourceState {
    /// No viewer, or its current file is not a still image.
    Idle,
    /// The current file's plaintext was requested.
    Fetching { file: i64 },
    /// The Fit host shows this file.
    Showing { file: i64 },
}

#[derive(Debug)]
pub enum SourceEvent {
    /// The viewer's current still image, or `None` when closed or showing another kind.
    Current(Option<i64>),
    /// A fetched file's plaintext path.
    Ready { file: i64, path: PathBuf },
}

#[derive(Debug, PartialEq, Eq)]
pub enum SourceEffect {
    Fetch {
        file: i64,
    },
    Show(PathBuf),
    /// Close the Fit host (its runner settles before any later `Show` starts a new one).
    Close,
}

#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub fn step(state: &mut SourceState, event: SourceEvent) -> Vec<SourceEffect> {
    match (&*state, event) {
        (SourceState::Idle, SourceEvent::Current(None)) => Vec::new(),
        (SourceState::Fetching { file } | SourceState::Showing { file }, SourceEvent::Current(Some(next)))
            if *file == next =>
        {
            Vec::new()
        }
        (
            SourceState::Idle | SourceState::Fetching { .. } | SourceState::Showing { .. },
            SourceEvent::Current(Some(file)),
        ) => {
            *state = SourceState::Fetching { file };
            // The old photo leaves the screen now; the new one's thumbnail shows while it loads.
            vec![SourceEffect::Close, SourceEffect::Fetch { file }]
        }
        (SourceState::Fetching { .. } | SourceState::Showing { .. }, SourceEvent::Current(None)) => {
            *state = SourceState::Idle;
            vec![SourceEffect::Close]
        }
        (SourceState::Fetching { file }, SourceEvent::Ready { file: answered, path }) if *file == answered => {
            *state = SourceState::Showing { file: answered };
            vec![SourceEffect::Show(path)]
        }
        // A late answer for a file the viewer left, or a repeat for one already shown.
        (SourceState::Idle | SourceState::Fetching { .. } | SourceState::Showing { .. }, SourceEvent::Ready { .. }) => {
            Vec::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready(file: i64) -> SourceEvent {
        SourceEvent::Ready {
            file,
            path: format!("/cache/{file}").into(),
        }
    }

    #[test]
    fn opening_fetches_then_shows_the_current_file() {
        let mut state = SourceState::Idle;
        assert_eq!(
            step(&mut state, SourceEvent::Current(Some(7))),
            [SourceEffect::Close, SourceEffect::Fetch { file: 7 }]
        );
        assert_eq!(step(&mut state, ready(7)), [SourceEffect::Show("/cache/7".into())]);
        assert_eq!(state, SourceState::Showing { file: 7 });
        // The same current file again (any rebuild) neither refetches nor reshows.
        assert!(step(&mut state, SourceEvent::Current(Some(7))).is_empty());
        assert!(step(&mut state, ready(7)).is_empty());
    }

    #[test]
    fn a_late_answer_for_a_file_the_viewer_left_changes_nothing() {
        let mut state = SourceState::Idle;
        step(&mut state, SourceEvent::Current(Some(7)));
        assert_eq!(
            step(&mut state, SourceEvent::Current(Some(8))),
            [SourceEffect::Close, SourceEffect::Fetch { file: 8 }]
        );
        assert!(step(&mut state, ready(7)).is_empty());
        assert_eq!(state, SourceState::Fetching { file: 8 });
        assert_eq!(step(&mut state, ready(8)), [SourceEffect::Show("/cache/8".into())]);
    }

    #[test]
    fn closing_or_leaving_still_images_closes_the_host_once() {
        let mut state = SourceState::Idle;
        assert!(step(&mut state, SourceEvent::Current(None)).is_empty());
        step(&mut state, SourceEvent::Current(Some(7)));
        step(&mut state, ready(7));
        assert_eq!(step(&mut state, SourceEvent::Current(None)), [SourceEffect::Close]);
        assert!(step(&mut state, SourceEvent::Current(None)).is_empty());
        // An answer arriving after close starts nothing.
        assert!(step(&mut state, ready(7)).is_empty());
        assert_eq!(state, SourceState::Idle);
    }
}
