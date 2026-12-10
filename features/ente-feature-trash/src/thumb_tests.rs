//! Thumbnail lifetime tests split out of `view_tests` for the 800-line file cap:
//! pruning when ids leave the list, and admission bounds in `ThumbCache` (widgets).

#![forbid(unsafe_code)]

use crate::fixture::{self, NOW_MICROS, USER_ID};
use crate::machine::TrashViewEvent;
use crate::view::{PageView, TrashScreen};

#[test]
fn thumbs_drop_ids_that_leave_the_list() {
    let mut screen = fixture::trash_scene("trash");
    assert!(!screen.view.items().is_empty());
    assert!(screen.thumb_count() > 0, "fixtures bind thumbs per tile");
    // A refresh that drops every id prunes every thumb with it.
    let attempt = match screen.update_view(TrashViewEvent::LoadRequested).as_slice() {
        [crate::machine::TrashViewEffect::LoadTrashPage { attempt, .. }] => *attempt,
        other => panic!("refresh must emit one page load, got {other:?}"),
    };
    screen.update_view(TrashViewEvent::PageLoaded {
        attempt,
        trash_cursor: 4242,
        items: vec![],
        total: 0,
        next_offset: None,
    });
    assert_eq!(screen.thumb_count(), 0, "unlisted ids lose their thumbs");
}

#[test]
fn thumbnail_admission_is_bounded_in_entries_and_bytes() {
    use crate::widgets::{THUMB_MAX_BYTES, THUMB_MAX_ENTRIES};

    fn px(width: u32, height: u32) -> rune::Pixels {
        let pixels = rune::Pixels::new();
        pixels.set(width, height, vec![0u8; (width * height * 4) as usize]);
        pixels
    }

    // Entry bound: tiny decodes still stop at the cap, oldest evicted first.
    let mut screen = TrashScreen::new(USER_ID, NOW_MICROS);
    for id in 1..=(THUMB_MAX_ENTRIES as i64 + 5) {
        screen.set_thumb(id, px(1, 1));
    }
    assert_eq!(
        screen.thumb_count(),
        THUMB_MAX_ENTRIES,
        "entries stop at the admission cap"
    );

    // Byte bound: fifty-million-byte budget admits twelve 4 MB decodes, not thirteen.
    let mut screen = TrashScreen::new(USER_ID, NOW_MICROS);
    for id in 1..=13 {
        screen.set_thumb(id, px(1000, 1000));
    }
    assert!(
        screen.thumb_bytes() <= THUMB_MAX_BYTES,
        "decoded bytes {} exceed the budget {THUMB_MAX_BYTES}",
        screen.thumb_bytes()
    );
    assert_eq!(screen.thumb_count(), 12, "the thirteenth decode evicts the oldest");

    // A single decode over the whole budget is never retained.
    screen.set_thumb(99, px(4000, 4000));
    assert_eq!(screen.thumb_count(), 12, "an oversize decode is refused at admission");
    assert!(screen.thumb_bytes() <= THUMB_MAX_BYTES);
}
