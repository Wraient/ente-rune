//! Shared harness for the viewer transition tests: Engine source with synthetic decode
//! bytes (no network, no threads, fake `now` clock). No `unwrap`/`expect` (workspace
//! clippy denies them under `-D warnings`); fallible lookups use `let ... else` with
//! `panic!`.

use ente_media::Rgba;
use rune::Pixels;

use super::*;
use crate::keymap::{KeyInput, Modifiers, ViewerKey};
use crate::slots::SlotState;
use crate::{FileKind, FullSource};

pub(crate) fn item(id: i64) -> ViewerItem {
    ViewerItem {
        id,
        title: format!("{id}.jpg"),
        creation_time: 0,
        kind: FileKind::Image,
        width: Some(64),
        height: Some(64),
        size_bytes: None,
        thumb: None,
    }
}

pub(crate) fn big_item(id: i64, width: u32, height: u32) -> ViewerItem {
    ViewerItem {
        id,
        title: format!("{id}.jpg"),
        creation_time: 0,
        kind: FileKind::Image,
        width: Some(width),
        height: Some(height),
        size_bytes: None,
        thumb: None,
    }
}

/// Item carrying a grid thumbnail of known decoded bytes (`width` x `height`
/// RGBA): the engine hands the viewer one thumb per timeline file.
pub(crate) fn item_with_thumb(id: i64, width: u32, height: u32) -> ViewerItem {
    let mut it = item(id);
    let thumb = Pixels::new();
    thumb.set(width, height, vec![0xAA; width as usize * height as usize * 4]);
    it.thumb = Some(thumb);
    it
}

/// Decoded bytes of every thumbnail the viewer still retains.
pub(crate) fn retained_thumb_bytes(state: &ViewerState) -> usize {
    open_state(state)
        .items
        .iter()
        .filter_map(|it| it.thumb.as_ref())
        .map(|thumb| {
            let (w, h) = thumb.size();
            w as usize * h as usize * 4
        })
        .sum()
}

pub(crate) fn video_item(id: i64) -> ViewerItem {
    ViewerItem {
        id,
        title: format!("{id}.mp4"),
        creation_time: 0,
        kind: FileKind::Video,
        width: Some(640),
        height: Some(360),
        size_bytes: None,
        thumb: None,
    }
}

pub(crate) fn viewport() -> Viewport {
    Viewport::new(1170.0, 710.0)
}

pub(crate) fn items(n: i64) -> Vec<ViewerItem> {
    (0..n).map(item).collect()
}

pub(crate) fn opened(n: usize, index: usize) -> (ViewerState, Vec<ViewerEffect>) {
    let mut state = ViewerState::new();
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::Open {
            source: Source::Engine,
            items: items(n as i64),
            index,
            viewport: viewport(),
            fullscreen: false,
        },
    );
    (state, fx)
}

pub(crate) fn open_of(items: Vec<ViewerItem>, index: usize) -> (ViewerState, Vec<ViewerEffect>) {
    let mut state = ViewerState::new();
    let fx = step(
        &mut state,
        0.0,
        ViewerEvent::Open {
            source: Source::Engine,
            items,
            index,
            viewport: viewport(),
            fullscreen: false,
        },
    );
    (state, fx)
}

pub(crate) fn fetch_attempt(fx: &[ViewerEffect], id: i64) -> u64 {
    for e in fx {
        if let ViewerEffect::FetchFullFile { file_id, attempt } = e
            && *file_id == id
        {
            return *attempt;
        }
    }
    panic!("no fetch requested for file {id}")
}

pub(crate) fn decode_attempt(fx: &[ViewerEffect], id: i64) -> u64 {
    for e in fx {
        if let ViewerEffect::DecodeFull { file_id, attempt, .. } = e
            && *file_id == id
        {
            return *attempt;
        }
    }
    panic!("no decode requested for file {id}")
}

pub(crate) fn decode_cap_issued(fx: &[ViewerEffect], id: i64) -> usize {
    for e in fx {
        if let ViewerEffect::DecodeFull { file_id, max_bytes, .. } = e
            && *file_id == id
        {
            return *max_bytes;
        }
    }
    panic!("no decode requested for file {id}")
}

pub(crate) fn sole_decode(fx: &[ViewerEffect]) -> (i64, u64) {
    let mut found = None;
    for e in fx {
        if let ViewerEffect::DecodeFull { file_id, attempt, .. } = e {
            if found.is_some() {
                panic!("more than one decode requested");
            }
            found = Some((*file_id, *attempt));
        }
    }
    let Some(found) = found else {
        panic!("no decode requested");
    };
    found
}

pub(crate) fn has_wake_at(fx: &[ViewerEffect]) -> bool {
    fx.iter().any(|e| matches!(e, ViewerEffect::WakeAt { .. }))
}

pub(crate) fn wake_armed(fx: &[ViewerEffect]) -> (f64, u64) {
    for e in fx {
        if let ViewerEffect::WakeAt { deadline, timer } = e {
            return (*deadline, *timer);
        }
    }
    panic!("no WakeAt emitted")
}

pub(crate) fn wake_due(fx: &[ViewerEffect]) -> f64 {
    wake_armed(fx).0
}

pub(crate) fn image_bytes(width: u32, height: u32) -> Rgba {
    let len = width as usize * height as usize * 4;
    Rgba {
        width,
        height,
        pixels: vec![7; len],
    }
}

pub(crate) fn ready_source(id: i64) -> FullSource {
    FullSource::Synthetic { seed: id as u64 }
}

/// Engine flow to `Ready` for the current file; returns the combined effects.
pub(crate) fn drive_current_ready(state: &mut ViewerState, now: f64, id: i64, attempt: u64) -> Vec<ViewerEffect> {
    let mut fx = step(
        state,
        now,
        ViewerEvent::FetchReady {
            file_id: id,
            attempt,
            source: ready_source(id),
        },
    );
    let decode = decode_attempt(&fx, id);
    fx.extend(step(
        state,
        now,
        ViewerEvent::Decoded {
            file_id: id,
            attempt: decode,
            result: Ok(fixture_image(64, 64)),
        },
    ));
    fx
}

pub(crate) fn fixture_image(width: u32, height: u32) -> DecodedImage {
    DecodedImage {
        rgba: image_bytes(width, height),
        exif: None,
    }
}

pub(crate) fn open_state(state: &ViewerState) -> &OpenViewer {
    let ViewerState::Open(open) = state else {
        panic!("viewer is not open");
    };
    open
}

pub(crate) fn slot_state(state: &ViewerState, id: i64) -> SlotState {
    let open = open_state(state);
    let Some(slot) = open.slots.iter().find(|s| s.file_id == id) else {
        panic!("no slot for file {id}");
    };
    slot.state.clone()
}

/// Peak-reservation tracker for tests: production keeps no running totals, so
/// probes that assert a high-water mark fold it here after every step.
pub(crate) fn track_peak(peak: &mut usize, state: &ViewerState) {
    *peak = (*peak).max(state.reserved_bytes());
}

pub(crate) fn plain(key: ViewerKey) -> KeyInput {
    KeyInput {
        key,
        mods: Modifiers::default(),
    }
}

pub(crate) fn alt(key: ViewerKey) -> KeyInput {
    KeyInput {
        key,
        mods: Modifiers {
            alt: true,
            ..Modifiers::default()
        },
    }
}

/// The live fetch a `SourceFailed` would replace, read before the step: the property
/// oracle requires the exact disposition the event asks for. `None` when the failure
/// cannot apply (another slide, a non-image, or a slot already decoding/showing/failed).
pub(crate) fn source_failure_probe(state: &ViewerState, event: &ViewerEvent) -> Option<(i64, bool)> {
    let ViewerState::Open(open) = state else {
        return None;
    };
    let ViewerEvent::SourceFailed { file_id, retryable } = event else {
        return None;
    };
    (open.current_item().id == *file_id
        && open.current_item().kind == FileKind::Image
        && open
            .slots
            .iter()
            .any(|s| s.file_id == *file_id && matches!(s.state, SlotState::Fetching { .. })))
    .then_some((*file_id, *retryable))
}

/// A source failure that replaced a live fetch must leave that fetch in exactly the
/// terminal disposition it asked for, so a retryable failure offers Retry and a
/// non-retryable one cannot be retried (`retry_current` only resets the former).
pub(crate) fn assert_source_failure(state: &ViewerState, probe: Option<(i64, bool)>) {
    let Some((file, retryable)) = probe else {
        return;
    };
    let open = open_state(state);
    let expected = if retryable {
        crate::slots::FailureDisposition::Retryable
    } else {
        crate::slots::FailureDisposition::Permanent
    };
    let slot = open.slots.iter().find(|s| s.file_id == file);
    assert!(
        matches!(
            slot.map(|s| &s.state),
            Some(SlotState::Failed { disposition, .. }) if *disposition == expected
        ),
        "a source failure asking retryable={retryable} must leave that disposition: {:?}",
        slot.map(|s| &s.state)
    );
}
