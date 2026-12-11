//! Link-machine pins for slice T4 wiring; expanded with the journey slice tests.

use super::trash_link::{ARCHIVE_PAGE, LinkEvent, LinkState, MutateTarget, entered_on_mount, link_step, scenes};
use crate::Section;
use ente_feature_trash::fixture;
use ente_sync::{MAX_PAGE_BYTES, MutateRequest};
use std::collections::VecDeque;

#[test]
fn archive_page_worst_case_fits_the_byte_cap() {
    let worst = ARCHIVE_PAGE * (std::mem::size_of::<ente_store::File>() + 512);
    assert!(worst <= MAX_PAGE_BYTES, "worst case {worst} over cap {MAX_PAGE_BYTES}");
    assert!(
        ARCHIVE_PAGE < ente_sync::MAX_QUERY_PAGE,
        "must not blindly use the row cap"
    );
}

#[test]
fn serializer_sends_one_then_releases_in_order() {
    let mut state = LinkState::Idle;
    let mut queue = VecDeque::new();
    let first = MutateRequest::MoveToTrash {
        attempt: 1,
        files: vec![1],
    };
    let second = MutateRequest::EmptyTrash {
        attempt: 1,
        last_updated_at: 9,
    };
    let sent = link_step(
        &mut state,
        &mut queue,
        LinkEvent::Submit {
            target: MutateTarget::GalleryOps,
            request: first.clone(),
        },
    );
    assert_eq!(sent, vec![first]);
    let sent = link_step(
        &mut state,
        &mut queue,
        LinkEvent::Submit {
            target: MutateTarget::TrashView,
            request: second.clone(),
        },
    );
    assert!(sent.is_empty(), "second waits while first is in flight");
    // A stale reply (wrong attempt) releases nothing.
    let sent = link_step(&mut state, &mut queue, LinkEvent::Reply { attempt: 99 });
    assert!(sent.is_empty());
    assert_eq!(
        state,
        LinkState::InFlight {
            target: MutateTarget::GalleryOps,
            attempt: 1
        }
    );
    let sent = link_step(&mut state, &mut queue, LinkEvent::Reply { attempt: 1 });
    assert_eq!(sent, vec![second]);
    let sent = link_step(&mut state, &mut queue, LinkEvent::Reply { attempt: 1 });
    assert!(sent.is_empty());
    assert_eq!(state, LinkState::Idle);
}

#[test]
fn entered_on_mount_fires_once_per_entry() {
    use super::trash_link::PagedScreen;
    let (now, entered) = entered_on_mount(super::trash_link::Entered::Elsewhere, Section::Trash);
    assert_eq!(entered, Some(PagedScreen::Trash));
    assert_eq!(now, super::trash_link::Entered::Trash);
    let (_, again) = entered_on_mount(now, Section::Trash);
    assert_eq!(again, None, "staying put does not reload");
    let (_, back) = entered_on_mount(now, Section::Photos);
    assert_eq!(back, None);
    let (_, archive) = entered_on_mount(super::trash_link::Entered::Trash, Section::Archive);
    assert_eq!(archive, Some(PagedScreen::Archive));
}

#[test]
fn registered_scenes_match_the_fixture_lists() {
    let names: Vec<&str> = scenes().iter().map(|(name, _)| *name).collect();
    let mut expected: Vec<&str> = fixture::SCENES_TRASH.iter().copied().collect();
    expected.extend(fixture::SCENES_ARCHIVE.iter().copied());
    assert_eq!(names, expected);
    assert_eq!(fixture::all_scenes().len(), names.len());
}
