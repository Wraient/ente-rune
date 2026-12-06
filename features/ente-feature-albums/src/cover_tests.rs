//! Cover admission, cancellation, generation fencing, budget eviction and silence pins.
#![forbid(unsafe_code)]

use super::fixture;
use super::machine::*;
use super::machine_tests::{is_rebuild_only, ready_mixed, section_ids};
use crate::covers::{MAX_COVER_BYTES, MAX_COVER_ENTRIES};

#[test]
fn stale_cover_answers_change_nothing() {
    let mut state = ready_mixed();
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    assert!(data.covers.decoding().is_empty());
    let fx = advance(
        &mut state,
        AlbumsEvent::CoverDecoded {
            id: 1,
            generation: 0,
            token: 0,
            result: Err(ente_media::DecodeError::TooLarge),
        },
    );
    assert!(fx.is_empty());
    advance(
        &mut state,
        AlbumsEvent::Resized {
            width: 1000.0,
            scale: 1.0,
            narrow: false,
        },
    );
    advance(&mut state, AlbumsEvent::VisibleRows(0..100));
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    let (id, generation, token) = data.covers.decoding().into_iter().next().expect("admitted");
    let fx = advance(
        &mut state,
        AlbumsEvent::CoverDecoded {
            id,
            generation,
            token: token + 1,
            result: Err(ente_media::DecodeError::TooLarge),
        },
    );
    assert!(fx.is_empty());
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    assert!(
        matches!(
            data.covers.get(&id).map(|cover| &cover.state),
            Some(CoverState::Decoding { .. })
        ),
        "the live attempt survives a wrong-token answer"
    );
}

#[test]
fn reload_replaces_the_list_and_cancels_decodes() {
    let mut state = ready_mixed();
    advance(
        &mut state,
        AlbumsEvent::Resized {
            width: 1000.0,
            scale: 1.0,
            narrow: false,
        },
    );
    let issued = advance(&mut state, AlbumsEvent::VisibleRows(0..100));
    let mut issued: Vec<(i64, u64)> = issued
        .iter()
        .filter_map(|effect| match effect {
            AlbumsEffect::Decode(job) => Some((job.id, job.token)),
            _ => None,
        })
        .collect();
    issued.sort_unstable();
    assert!(!issued.is_empty(), "visible covers are admitted");
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    let old_generation = data.covers.generation;
    let fx = advance(
        &mut state,
        AlbumsEvent::AlbumsLoaded {
            attempt: 0,
            albums: fixture::shared_only(),
        },
    );
    assert!(fx.iter().any(|effect| matches!(effect, AlbumsEffect::Rebuild)));
    let mut cancelled: Vec<(i64, u64)> = fx
        .iter()
        .find_map(|effect| match effect {
            AlbumsEffect::CancelCovers { targets } => Some(targets.clone()),
            _ => None,
        })
        .expect("reload cancels in-flight decodes");
    cancelled.sort_unstable();
    assert_eq!(cancelled, issued, "the reload cancels exactly the issued attempts");
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    assert!(
        data.covers
            .decoding()
            .into_iter()
            .all(|(_, generation, _)| generation == old_generation + 1),
        "reload fences the generation and re-admits"
    );
    assert!(!data.covers.decoding().is_empty(), "visible covers are re-admitted");
    assert_eq!(section_ids(&state, Section::Mine), vec![21, 22, 23]);
    assert_eq!(section_ids(&state, Section::SharedWithYou), vec![21, 22, 23]);
}

#[test]
fn reload_preserves_sort_and_readmits_without_waiting_for_visible_rows() {
    let mut state = ready_mixed();
    advance(&mut state, AlbumsEvent::ChangeSort(SortBy::NameAsc));
    advance(
        &mut state,
        AlbumsEvent::Resized {
            width: 1000.0,
            scale: 1.0,
            narrow: false,
        },
    );
    advance(&mut state, AlbumsEvent::VisibleRows(0..100));
    advance(
        &mut state,
        AlbumsEvent::AlbumsLoaded {
            attempt: 1,
            albums: fixture::mixed(),
        },
    );
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    assert_eq!(data.sort_by, SortBy::NameAsc);
    assert!(
        !data.covers.decoding().is_empty(),
        "reload re-admits with no new report"
    );
}

#[test]
fn budget_drop_fails_the_cover_while_cancel_is_silent() {
    let mut state = ready_mixed();
    advance(
        &mut state,
        AlbumsEvent::Resized {
            width: 1000.0,
            scale: 1.0,
            narrow: false,
        },
    );
    advance(&mut state, AlbumsEvent::VisibleRows(0..100));
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    let (id, generation, token) = data.covers.decoding().into_iter().next().expect("admitted cover");
    let reserved_before = data.covers.reserved;
    let fx = advance(
        &mut state,
        AlbumsEvent::CoverDropped {
            id,
            generation,
            token,
            reason: ente_media::DropReason::Cancelled,
        },
    );
    assert!(
        fx.iter().any(|effect| matches!(
            effect,
            AlbumsEffect::Decode(job) if job.id == id && job.token != token
        )),
        "retiring re-admits the still-visible cover with a fresh token"
    );
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    let (_, live_generation, live_token) = data
        .covers
        .decoding()
        .into_iter()
        .find(|(live, _, _)| *live == id)
        .expect("re-admitted");
    assert_eq!(live_generation, generation);
    assert_ne!(live_token, token);
    assert!(
        data.covers.reserved <= reserved_before,
        "no reservation leaks across the retire"
    );
    let fx = advance(
        &mut state,
        AlbumsEvent::CoverDropped {
            id,
            generation: live_generation,
            token: live_token,
            reason: ente_media::DropReason::Budget,
        },
    );
    assert!(is_rebuild_only(&fx));
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    assert!(matches!(
        data.covers.get(&id).map(|cover| &cover.state),
        Some(CoverState::Failed)
    ));
    let fx = advance(
        &mut state,
        AlbumsEvent::CoverDecoded {
            id,
            generation,
            token,
            result: Err(ente_media::DecodeError::TooLarge),
        },
    );
    assert!(fx.is_empty(), "a late answer for the failed attempt changes nothing");
}

#[test]
fn cancelled_covers_retire_and_readmit_with_a_fresh_token() {
    let mut state = ready_mixed();
    advance(
        &mut state,
        AlbumsEvent::Resized {
            width: 1000.0,
            scale: 1.0,
            narrow: false,
        },
    );
    advance(&mut state, AlbumsEvent::VisibleRows(0..100));
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    let (id, generation, token) = data.covers.decoding().into_iter().next().expect("admitted");
    let reserved_before = data.covers.reserved;
    let fx = advance(&mut state, AlbumsEvent::VisibleRows(100000..100010));
    assert!(
        fx.iter().any(|effect| matches!(
            effect,
            AlbumsEffect::CancelCovers { targets } if targets.iter().any(|(live, _)| *live == id)
        )),
        "scrolling away cancels the in-flight decode"
    );
    let _ = advance(
        &mut state,
        AlbumsEvent::CoverDropped {
            id,
            generation,
            token,
            reason: ente_media::DropReason::Cancelled,
        },
    );
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    assert!(
        matches!(data.covers.get(&id).map(|cover| &cover.state), Some(CoverState::Absent)),
        "a cancelled cover retires to Absent, never Failed"
    );
    assert!(
        data.covers.reserved < reserved_before,
        "the retired reservation is released"
    );
    let fx = advance(&mut state, AlbumsEvent::VisibleRows(0..100));
    assert!(fx.iter().any(|effect| matches!(effect, AlbumsEffect::Decode(_))));
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    let (_, live_generation, live_token) = data
        .covers
        .decoding()
        .into_iter()
        .find(|(live, _, _)| *live == id)
        .expect("re-admitted");
    assert_ne!(live_token, token, "a fresh token fences off the retired attempt");
    assert_eq!(live_generation, generation);
    let fx = advance(
        &mut state,
        AlbumsEvent::CoverDecoded {
            id,
            generation,
            token,
            result: Err(ente_media::DecodeError::TooLarge),
        },
    );
    assert!(fx.is_empty());
}

#[test]
fn scale_change_clearing_covers_emits_rebuild_even_with_unchanged_columns() {
    // Checklist #46: clearing painted pixels must emit Rebuild even when columns/tile match
    // and no new cover is immediately admitted (empty visible range).
    let mut state = ready_mixed();
    advance(
        &mut state,
        AlbumsEvent::Resized {
            width: 1000.0,
            scale: 1.0,
            narrow: false,
        },
    );
    advance(&mut state, AlbumsEvent::VisibleRows(0..100));
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    let (id, generation, token) = data.covers.decoding().into_iter().next().expect("admitted");
    let cost = 144 * 144 * 4;
    let fx = advance(
        &mut state,
        AlbumsEvent::CoverDecoded {
            id,
            generation,
            token,
            result: Ok(ente_media::Rgba {
                width: 144,
                height: 144,
                pixels: vec![0u8; cost],
            }),
        },
    );
    assert!(fx.iter().any(|e| matches!(e, AlbumsEffect::Paint { .. })));
    // Scroll to an empty range so the scale resize does not admit new covers, then change DPI.
    advance(&mut state, AlbumsEvent::VisibleRows(100..100));
    let fx = advance(
        &mut state,
        AlbumsEvent::Resized {
            width: 1000.0,
            scale: 2.0,
            narrow: false,
        },
    );
    assert!(
        fx.iter().any(|e| matches!(e, AlbumsEffect::Rebuild)),
        "clearing old covers emits Rebuild so the view drops its handles"
    );
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    assert_eq!(data.covers.reserved, 0);
}

#[test]
fn full_covers_evict_offscreen_ready_ones_before_refusing() {
    let mut albums = Vec::new();
    for id in 1..=700i64 {
        albums.push(AlbumEntry {
            id,
            name: format!("Album {id}"),
            file_count: 1,
            cover_file_id: Some(id),
            kind: AlbumKind::Album,
            pinned: false,
            updated_us: Some(id),
        });
    }
    let mut state = AlbumsState::Loading {
        attempt: 0,
        viewport: None,
        generation: 0,
        sort_by: SortBy::DEFAULT,
    };
    advance(&mut state, AlbumsEvent::AlbumsLoaded { attempt: 0, albums });
    advance(
        &mut state,
        AlbumsEvent::Resized {
            width: 4000.0,
            scale: 1.0,
            narrow: false,
        },
    );
    // 24 columns of 144 px covers (82,944 bytes): 606 fit under the 48 MiB base cap. Two
    // windows of 12 tile rows fill 576 Ready covers; the last 124 then fit only by evicting.
    let cost = 144usize * 144 * 4;
    for window in [0..13, 13..25] {
        advance(&mut state, AlbumsEvent::VisibleRows(window));
        decode_all_ready(&mut state);
    }
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    let ready_before: Vec<i64> = data
        .covers
        .entries
        .iter()
        .filter(|(_, cover)| matches!(cover.state, CoverState::Ready { .. }))
        .map(|(id, _)| *id)
        .collect();
    assert_eq!(ready_before.len(), 576);
    assert!(
        data.covers.reserved + 124 * cost > MAX_COVER_BYTES,
        "the last window overflows"
    );
    let fx = advance(&mut state, AlbumsEvent::VisibleRows(25..31));
    assert_eq!(decodes(&fx).len(), 124, "every visible cover is admitted, none refused");
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    assert!(data.covers.reserved <= MAX_COVER_BYTES, "byte bound holds");
    assert!(
        ready_before.iter().any(|id| !matches!(
            data.covers.get(id).map(|cover| &cover.state),
            Some(CoverState::Ready { .. })
        )),
        "an offscreen Ready cover was evicted"
    );
}

fn decode_all_ready(state: &mut AlbumsState) {
    let AlbumsState::Ready(data) = &*state else {
        panic!("not ready");
    };
    for (id, generation, token) in data.covers.decoding() {
        let image = ente_media::Rgba {
            width: 144,
            height: 144,
            pixels: vec![0u8; 144 * 144 * 4],
        };
        let result = Ok(image);
        advance(
            state,
            AlbumsEvent::CoverDecoded {
                id,
                generation,
                token,
                result,
            },
        );
    }
}

#[test]
fn retired_absent_covers_do_not_block_entry_budget() {
    let mut albums = Vec::new();
    for id in 1..=3500i64 {
        albums.push(AlbumEntry {
            id,
            name: format!("Album {id}"),
            file_count: 1,
            cover_file_id: Some(id),
            kind: AlbumKind::Album,
            pinned: false,
            updated_us: Some(id),
        });
    }
    let mut state = AlbumsState::Loading {
        attempt: 0,
        viewport: None,
        generation: 0,
        sort_by: SortBy::DEFAULT,
    };
    advance(&mut state, AlbumsEvent::AlbumsLoaded { attempt: 0, albums });
    // Compact 0.5x covers (64 px, 16 KiB) let the entry cap bind before the byte cap so
    // retired `Absent` entries fill all `MAX_COVER_ENTRIES` slots cleanly.
    advance(
        &mut state,
        AlbumsEvent::Resized {
            width: 4000.0,
            scale: 0.5,
            narrow: true,
        },
    );
    let windows = [(1, 25), (25, 50), (50, 75), (75, 100)];
    let mut retired = 0;
    for (start, end) in windows {
        advance(&mut state, AlbumsEvent::VisibleRows(start..end));
        let batch: Vec<(i64, u64, u64)> = match &state {
            AlbumsState::Ready(data) => data.covers.decoding(),
            _ => panic!("not ready"),
        };
        assert!(!batch.is_empty(), "window {start} admits covers");
        advance(&mut state, AlbumsEvent::VisibleRows(200..200));
        for (id, generation, token) in batch {
            advance(
                &mut state,
                AlbumsEvent::CoverDropped {
                    id,
                    generation,
                    token,
                    reason: ente_media::DropReason::Cancelled,
                },
            );
            retired += 1;
        }
    }
    assert!(retired >= MAX_COVER_ENTRIES, "retired entries fill the entry cap");
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    assert_eq!(
        data.covers.entries.len(),
        MAX_COVER_ENTRIES,
        "retired entries fill the entry cap"
    );
    advance(&mut state, AlbumsEvent::VisibleRows(100..105));
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    assert!(!data.covers.decoding().is_empty(), "eviction makes room for new covers");
    assert!(data.covers.entries.len() <= MAX_COVER_ENTRIES, "entry bound holds");
    assert!(data.covers.reserved <= MAX_COVER_BYTES, "byte bound holds");
}

#[test]
fn late_answers_from_before_a_reload_cannot_match() {
    let mut state = ready_mixed();
    advance(
        &mut state,
        AlbumsEvent::Resized {
            width: 1000.0,
            scale: 1.0,
            narrow: false,
        },
    );
    advance(&mut state, AlbumsEvent::VisibleRows(0..100));
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    let (id, generation, token) = data.covers.decoding().into_iter().next().expect("admitted");
    advance(
        &mut state,
        AlbumsEvent::AlbumsLoaded {
            attempt: 1,
            albums: fixture::mixed(),
        },
    );
    advance(&mut state, AlbumsEvent::VisibleRows(0..100));
    for event in [
        AlbumsEvent::CoverDecoded {
            id,
            generation,
            token,
            result: Err(ente_media::DecodeError::TooLarge),
        },
        AlbumsEvent::CoverDropped {
            id,
            generation,
            token,
            reason: ente_media::DropReason::Budget,
        },
    ] {
        let fx = advance(&mut state, event);
        assert!(fx.is_empty(), "a predecessor answer changes nothing");
    }
    assert!(matches!(state, AlbumsState::Ready(_)));
}

#[test]
fn repeated_failures_stay_quiet() {
    let mut state = ready_mixed();
    advance(
        &mut state,
        AlbumsEvent::Resized {
            width: 1000.0,
            scale: 1.0,
            narrow: false,
        },
    );
    advance(&mut state, AlbumsEvent::VisibleRows(0..100));
    for _ in 0..1000 {
        let fx = advance(
            &mut state,
            AlbumsEvent::CoverDropped {
                id: 1,
                generation: 0,
                token: 999,
                reason: ente_media::DropReason::Cancelled,
            },
        );
        assert!(fx.is_empty());
    }
    assert!(matches!(state, AlbumsState::Ready(_)));
}

#[test]
fn admission_is_bounded_in_entries_and_bytes() {
    // Every row is "visible", so the cap follows the visible demand and the entry bound
    // is what stops admission; bytes stay exactly admitted x cost (144 px, then 64 px).
    for (narrow, scale, count, cost) in [(false, 1.0, 2100i64, 82_944usize), (true, 0.5, 3000i64, 16_384)] {
        let mut albums = Vec::new();
        for id in 1..=count {
            albums.push(AlbumEntry {
                id,
                name: format!("Album {id}"),
                file_count: 1,
                cover_file_id: Some(id),
                kind: AlbumKind::Album,
                pinned: false,
                updated_us: Some(id),
            });
        }
        let mut state = AlbumsState::Loading {
            attempt: 0,
            viewport: None,
            generation: 0,
            sort_by: SortBy::DEFAULT,
        };
        advance(&mut state, AlbumsEvent::AlbumsLoaded { attempt: 0, albums });
        advance(
            &mut state,
            AlbumsEvent::Resized {
                width: 4000.0,
                scale,
                narrow,
            },
        );
        advance(&mut state, AlbumsEvent::VisibleRows(0..100000));
        let AlbumsState::Ready(data) = &state else {
            panic!("not ready");
        };
        let admitted = data.covers.decoding().len();
        assert!(admitted > 100, "the visible window admits covers");
        assert!(admitted <= MAX_COVER_ENTRIES, "entry bound holds");
        assert_eq!(
            data.covers.reserved,
            admitted * cost,
            "bytes are reserved per admitted cover"
        );
        assert!(admitted < count as usize, "the caps leave the rest as placeholders");
    }
}

#[test]
fn offscreen_failed_covers_are_reclaimed_under_entry_pressure() {
    let mut albums = Vec::new();
    for id in 1..=4000i64 {
        albums.push(AlbumEntry {
            id,
            name: format!("Album {id}"),
            file_count: 1,
            cover_file_id: Some(id),
            kind: AlbumKind::Album,
            pinned: false,
            updated_us: Some(id),
        });
    }
    let mut state = AlbumsState::Loading {
        attempt: 0,
        viewport: None,
        generation: 0,
        sort_by: SortBy::DEFAULT,
    };
    advance(&mut state, AlbumsEvent::AlbumsLoaded { attempt: 0, albums });
    advance(
        &mut state,
        AlbumsEvent::Resized {
            width: 4000.0,
            scale: 0.5,
            narrow: true,
        },
    );
    // Fill all `MAX_COVER_ENTRIES` slots with failed covers across successive windows.
    for (start, end) in [(1, 25), (25, 50), (50, 75), (75, 100)] {
        advance(&mut state, AlbumsEvent::VisibleRows(start..end));
        let batch: Vec<(i64, u64, u64)> = match &state {
            AlbumsState::Ready(data) => data.covers.decoding(),
            _ => panic!("not ready"),
        };
        for (id, generation, token) in batch {
            advance(
                &mut state,
                AlbumsEvent::CoverDecoded {
                    id,
                    generation,
                    token,
                    result: Err(ente_media::DecodeError::TooLarge),
                },
            );
        }
    }
    // While still on window (75..100), those visible failed covers stay suppressed (no retry).
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    assert_eq!(data.covers.entries.len(), MAX_COVER_ENTRIES);
    assert!(data.covers.decoding().is_empty(), "visible failures stay suppressed");

    // Scrolling to new unseen albums must reclaim offscreen Failed entries so admission works.
    advance(&mut state, AlbumsEvent::VisibleRows(100..105));
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    assert!(
        !data.covers.decoding().is_empty(),
        "offscreen failures do not wedge admit"
    );
    assert!(data.covers.entries.len() <= MAX_COVER_ENTRIES);
}

fn decodes(fx: &[AlbumsEffect]) -> Vec<(i64, u64)> {
    fx.iter()
        .filter_map(|effect| match effect {
            AlbumsEffect::Decode(job) => Some((job.id, job.token)),
            _ => None,
        })
        .collect()
}

#[test]
fn scrolled_away_cover_cancels_once_and_readmits_after_its_answer() {
    let mut state = ready_mixed();
    advance(
        &mut state,
        AlbumsEvent::Resized {
            width: 1000.0,
            scale: 1.0,
            narrow: false,
        },
    );
    let (id, token) = decodes(&advance(&mut state, AlbumsEvent::VisibleRows(0..100)))[0];
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    let generation = data.covers.generation;
    let fx = advance(&mut state, AlbumsEvent::VisibleRows(100000..100010));
    assert!(fx.iter().any(|effect| matches!(
        effect,
        AlbumsEffect::CancelCovers { targets } if targets.contains(&(id, token))
    )));
    let stale = AlbumsEvent::CoverDecoded {
        id,
        generation,
        token: token + 999,
        result: Err(ente_media::DecodeError::TooLarge),
    };
    assert!(
        advance(&mut state, stale).is_empty(),
        "a stale answer re-sends no cancel"
    );
    assert!(advance(&mut state, AlbumsEvent::VisibleRows(100000..100010)).is_empty());
    let fx = advance(&mut state, AlbumsEvent::VisibleRows(0..100));
    assert!(
        !decodes(&fx).iter().any(|(live, _)| *live == id),
        "no second decode while the cancelled attempt is unanswered"
    );
    let image = ente_media::Rgba {
        width: 1,
        height: 1,
        pixels: vec![0; 4],
    };
    let fx = advance(
        &mut state,
        AlbumsEvent::CoverDecoded {
            id,
            generation,
            token,
            result: Ok(image),
        },
    );
    assert!(!fx.iter().any(|effect| matches!(effect, AlbumsEffect::Paint { .. })));
    let readmitted = decodes(&fx);
    assert!(
        readmitted.iter().any(|(live, fresh)| *live == id && *fresh != token),
        "the answered cancel frees the cover to readmit with a fresh token"
    );
}

#[test]
fn reversed_visible_range_is_empty_and_cancels() {
    let mut state = ready_mixed();
    advance(
        &mut state,
        AlbumsEvent::Resized {
            width: 1000.0,
            scale: 1.0,
            narrow: false,
        },
    );
    advance(&mut state, AlbumsEvent::VisibleRows(0..100));
    #[allow(clippy::reversed_empty_ranges)] // reason: the reversed range is the input under test.
    let reversed = 3..2;
    let fx = advance(&mut state, AlbumsEvent::VisibleRows(reversed));
    assert!(
        fx.iter()
            .any(|effect| matches!(effect, AlbumsEffect::CancelCovers { .. }))
    );
    assert!(decodes(&fx).is_empty());
}

#[test]
fn large_high_dpi_viewport_admits_every_visible_cover() {
    // 3840 pt at 2x: 23 columns of 288 px covers (331,776 bytes each); eight tile rows show
    // 184 covers, 61 MB, above the 48 MiB base cap (the gallery's `ActiveBudget::plan`
    // precedent raises the cap to the visible demand).
    let albums: Vec<AlbumEntry> = (1..=400i64)
        .map(|id| AlbumEntry {
            id,
            name: format!("Album {id}"),
            file_count: 1,
            cover_file_id: Some(id),
            kind: AlbumKind::Album,
            pinned: false,
            updated_us: Some(id),
        })
        .collect();
    let mut state = AlbumsState::Loading {
        attempt: 0,
        viewport: None,
        generation: 0,
        sort_by: SortBy::DEFAULT,
    };
    advance(&mut state, AlbumsEvent::AlbumsLoaded { attempt: 0, albums });
    advance(
        &mut state,
        AlbumsEvent::Resized {
            width: 3840.0,
            scale: 2.0,
            narrow: false,
        },
    );
    let fx = advance(&mut state, AlbumsEvent::VisibleRows(0..9));
    assert_eq!(decodes(&fx).len(), 184);
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    assert_eq!(data.covers.reserved, 184 * 331_776);
    assert!(data.covers.reserved > MAX_COVER_BYTES);
}
