//! Pins for the round-2 review findings on PR #119: entry-cap re-admission, empty-range
//! trim, rebuild-on-eviction, failed-cover reload, hidden-on-reload cancel, and settled
//! query answers. Each test fails without its fix (mutation-verified by reverting).
#![forbid(unsafe_code)]

use super::fixture;
use super::machine::*;
use super::machine_tests::{is_rebuild_only, ready_mixed};
use crate::covers::{MAX_COVER_BYTES, MAX_COVER_ENTRIES};
use crate::layout::AlbumRow;

fn albums(count: i64) -> Vec<AlbumEntry> {
    (1..=count)
        .map(|id| AlbumEntry {
            id,
            name: format!("Album {id}"),
            file_count: 1,
            cover_file_id: Some(id),
            kind: AlbumKind::Album,
            pinned: false,
            updated_us: Some(id),
        })
        .collect()
}

fn loading() -> AlbumsState {
    AlbumsState::Loading {
        attempt: 0,
        viewport: None,
        generation: 0,
        sort_by: SortBy::DEFAULT,
        visible: None,
    }
}

fn ready_ids(state: &AlbumsState) -> Vec<i64> {
    let AlbumsState::Ready(data) = state else {
        panic!("not ready");
    };
    let mut ids: Vec<i64> = data
        .covers
        .entries
        .iter()
        .filter(|(_, cover)| matches!(cover.state, CoverState::Ready { .. }))
        .map(|(id, _)| *id)
        .collect();
    ids.sort_unstable();
    ids
}

fn cancelling_count(state: &AlbumsState) -> usize {
    let AlbumsState::Ready(data) = state else {
        panic!("not ready");
    };
    data.covers
        .entries
        .values()
        .filter(|cover| matches!(cover.state, CoverState::Cancelling { .. }))
        .count()
}

#[test]
fn absent_cover_readmits_at_the_entry_cap() {
    // Round 2: a retired `Absent` entry already holds its slot, so the entry cap binds
    // only new keys. 2048 compact covers fill the map while bytes still fit; retiring
    // one to `Absent` re-admits it with a fresh token instead of wedging blank.
    let mut state = loading();
    advance(
        &mut state,
        AlbumsEvent::AlbumsLoaded {
            attempt: 0,
            albums: albums(MAX_COVER_ENTRIES as i64),
        },
    );
    advance(
        &mut state,
        AlbumsEvent::Resized {
            width: 4000.0,
            scale: 0.5,
            narrow: true,
        },
    );
    advance(&mut state, AlbumsEvent::VisibleRows(0..100000));
    let (id, generation, token) = match &state {
        AlbumsState::Ready(data) => {
            assert_eq!(data.covers.entries.len(), MAX_COVER_ENTRIES);
            assert!(data.covers.reserved <= MAX_COVER_BYTES);
            data.covers.decoding().into_iter().next().expect("admitted")
        }
        _ => panic!("not ready"),
    };
    let fx = advance(
        &mut state,
        AlbumsEvent::CoverDropped {
            id,
            generation,
            token,
            reason: ente_media::DropReason::Cancelled,
        },
    );
    let mut decoded: Vec<(i64, u64)> = Vec::new();
    let mut rebuilds = 0;
    for effect in &fx {
        match effect {
            AlbumsEffect::Decode(job) => decoded.push((job.id, job.token)),
            AlbumsEffect::Rebuild => rebuilds += 1,
            AlbumsEffect::CancelCovers { .. } => panic!("one retire cancels nothing"),
            _ => panic!("retiring one cover admits only itself"),
        }
    }
    assert_eq!(decoded.len(), 1, "the retired cover is re-admitted");
    assert_eq!(decoded[0].0, id);
    assert_ne!(decoded[0].1, token, "re-admission mints a fresh token");
    assert_eq!(rebuilds, 1);
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    assert!(matches!(
        data.covers.get(&id).map(|cover| &cover.state),
        Some(CoverState::Decoding { .. })
    ));
    assert_eq!(data.covers.entries.len(), MAX_COVER_ENTRIES, "entry bound holds");
}

#[test]
fn empty_visible_range_trims_offscreen_ready_covers() {
    // Round 2: an emptied visible range leaves the previous set resident. 160 charged
    // 288 px covers (53 MiB) exceed the 48 MiB base cap once the range empties, so the
    // admission trims offscreen `Ready` covers until the reservation fits, keeps the
    // `Cancelling` charges until their answers arrive, and rebuilds so the view
    // releases the dropped handles.
    let cost = 288usize * 288 * 4;
    let mut state = loading();
    advance(
        &mut state,
        AlbumsEvent::AlbumsLoaded {
            attempt: 0,
            albums: albums(160),
        },
    );
    advance(
        &mut state,
        AlbumsEvent::Resized {
            width: 1000.0,
            scale: 2.0,
            narrow: false,
        },
    );
    advance(&mut state, AlbumsEvent::VisibleRows(0..100));
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    assert_eq!(data.covers.decoding().len(), 160);
    // Settle the first ten tile rows fully: their rows stay wanted while the rest parks.
    let tile_rows: Vec<Vec<i64>> = match &data.layout {
        LayoutState::Measured(layout) => layout
            .rows
            .iter()
            .filter_map(|row| match row {
                AlbumRow::TileRow(indices) => Some(indices.iter().map(|&index| data.albums[index].id).collect()),
                _ => None,
            })
            .collect(),
        LayoutState::Unmeasured => panic!("measured"),
    };
    assert!(tile_rows.len() >= 11, "160 albums need their tile rows");
    let settled: Vec<i64> = tile_rows.iter().take(10).flatten().copied().collect();
    let mut tokens: std::collections::HashMap<i64, (u64, u64)> = std::collections::HashMap::new();
    for (id, generation, token) in data.covers.decoding() {
        tokens.insert(id, (generation, token));
    }
    for id in &settled {
        let (generation, token) = tokens.remove(id).expect("settled rows decode");
        advance(
            &mut state,
            AlbumsEvent::CoverDecoded {
                id: *id,
                generation,
                token,
                result: Ok(ente_media::Rgba {
                    width: 288,
                    height: 288,
                    pixels: vec![0u8; cost],
                }),
            },
        );
    }
    assert_eq!(ready_ids(&state).len(), settled.len());
    // Show only the settled rows: the rest parks as `Cancelling` with its charge kept.
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    let LayoutState::Measured(layout) = &data.layout else {
        panic!("measured");
    };
    let last_settled = layout
        .rows
        .iter()
        .position(|row| match row {
            AlbumRow::TileRow(indices) => indices
                .iter()
                .any(|&index| data.albums[index].id == settled[settled.len() - 1]),
            _ => false,
        })
        .expect("settled rows are laid out");
    advance(&mut state, AlbumsEvent::VisibleRows(0..last_settled + 1));
    assert_eq!(cancelling_count(&state), 160 - settled.len());
    // Empty the range: nothing is wanted, so nothing cancels or admits, but the trim
    // drops offscreen `Ready` covers until the reservation fits the base cap.
    let fx = advance(&mut state, AlbumsEvent::VisibleRows(0..0));
    assert!(is_rebuild_only(&fx), "the trim rebuilds so the view drops handles");
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    assert!(
        data.covers.reserved <= MAX_COVER_BYTES,
        "the reservation fits the base cap: {}",
        data.covers.reserved
    );
    assert!(
        ready_ids(&state).len() < settled.len(),
        "offscreen Ready covers were trimmed"
    );
    assert_eq!(
        cancelling_count(&state),
        160 - settled.len(),
        "parked charges stay until their answers arrive"
    );
}

#[test]
fn eviction_without_admission_still_rebuilds() {
    // Round 2: eviction frees bytes but the admission still fails. 170 charged 288 px
    // covers (56 MiB) exceed the 48 MiB cap; reporting a range with only two new
    // covers evicts the now-offscreen `Ready` row without fitting the admission, and
    // the transition still rebuilds so the view releases its clone.
    let cost = 288usize * 288 * 4;
    let mut state = loading();
    advance(
        &mut state,
        AlbumsEvent::AlbumsLoaded {
            attempt: 0,
            albums: albums(170),
        },
    );
    advance(
        &mut state,
        AlbumsEvent::Resized {
            width: 1000.0,
            scale: 2.0,
            narrow: false,
        },
    );
    let (tile_start, tile_end) = match &state {
        AlbumsState::Ready(data) => match &data.layout {
            LayoutState::Measured(layout) => {
                let tile: Vec<usize> = layout
                    .rows
                    .iter()
                    .enumerate()
                    .filter(|(_, row)| matches!(row, AlbumRow::TileRow(_)))
                    .map(|(index, _)| index)
                    .collect();
                (*tile.first().expect("tile rows"), tile.last().expect("tile rows") + 1)
            }
            LayoutState::Unmeasured => panic!("measured"),
        },
        _ => panic!("not ready"),
    };
    // Show every tile row but the last: its two albums stay entry-less and new.
    advance(&mut state, AlbumsEvent::VisibleRows(tile_start..tile_end - 1));
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    assert_eq!(data.covers.decoding().len(), 168, "every shown cover is admitted");
    let reserved_before = data.covers.reserved;
    assert!(reserved_before > MAX_COVER_BYTES, "the set overflows the base cap");
    // Settle the whole second-to-last tile row: it is wanted now, offscreen next.
    let ready_row: Vec<(i64, u64, u64)> = match &data.layout {
        LayoutState::Measured(layout) => match &layout.rows[tile_end - 2] {
            AlbumRow::TileRow(indices) => indices
                .iter()
                .map(|&index| {
                    let id = data.albums[index].id;
                    data.covers
                        .decoding()
                        .into_iter()
                        .find(|(live, _, _)| *live == id)
                        .expect("shown rows decode")
                })
                .collect(),
            _ => panic!("tile row"),
        },
        LayoutState::Unmeasured => panic!("measured"),
    };
    assert_eq!(ready_row.len(), 6);
    for (id, generation, token) in &ready_row {
        advance(
            &mut state,
            AlbumsEvent::CoverDecoded {
                id: *id,
                generation: *generation,
                token: *token,
                result: Ok(ente_media::Rgba {
                    width: 288,
                    height: 288,
                    pixels: vec![0u8; cost],
                }),
            },
        );
    }
    let ready_ids_before = ready_ids(&state);
    assert_eq!(ready_ids_before.len(), 6);
    // Report the last two rows: the new row cannot fit, the ready row parks nothing.
    advance(&mut state, AlbumsEvent::VisibleRows(tile_end - 2..tile_end));
    assert_eq!(cancelling_count(&state), 162, "everything else parks with its charge");
    // Report only the new row: the ready row evicts, the admission still fails.
    let fx = advance(&mut state, AlbumsEvent::VisibleRows(tile_end - 1..tile_end));
    assert!(is_rebuild_only(&fx), "the eviction rebuilds without any admission");
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    for id in ready_ids_before {
        assert!(data.covers.get(&id).is_none(), "the offscreen Ready cover was evicted");
    }
    assert!(
        data.covers.decoding().is_empty(),
        "the blocked admission decodes nothing"
    );
    assert_eq!(
        data.covers.reserved,
        reserved_before - 6 * cost,
        "only the evicted bytes were released"
    );
}

#[test]
fn reload_readmits_failed_covers_with_a_fresh_token() {
    // Round 2: a cover refused by the pool fails closed, and a reload re-admits it.
    // The reload carry drops `Failed` entries, so the failed album has no entry and
    // admission requests a fresh decode; late answers for the old token no-op.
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
    let (id, generation, token) = match &state {
        AlbumsState::Ready(data) => data.covers.decoding().into_iter().next().expect("admitted"),
        _ => panic!("not ready"),
    };
    let fx = advance(
        &mut state,
        AlbumsEvent::CoverDropped {
            id,
            generation,
            token,
            reason: ente_media::DropReason::Budget,
        },
    );
    assert!(is_rebuild_only(&fx), "the refused submit fails the cover closed");
    let fx = advance(&mut state, AlbumsEvent::Reload);
    assert!(matches!(fx.as_slice(), [AlbumsEffect::Load { attempt: 1 }]));
    let fx = advance(
        &mut state,
        AlbumsEvent::AlbumsLoaded {
            attempt: 1,
            albums: fixture::mixed(),
        },
    );
    let mut decoded: Vec<(i64, u64)> = Vec::new();
    for effect in &fx {
        match effect {
            AlbumsEffect::Decode(job) => decoded.push((job.id, job.token)),
            AlbumsEffect::Rebuild | AlbumsEffect::CancelCovers { .. } => {}
            _ => panic!("an identical reload only re-admits the failed cover"),
        }
    }
    assert_eq!(decoded.len(), 1, "exactly the failed cover decodes again");
    assert_eq!(decoded[0].0, id);
    assert_ne!(decoded[0].1, token, "the retry mints a fresh token");
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    assert!(matches!(
        data.covers.get(&id).map(|cover| &cover.state),
        Some(CoverState::Decoding { .. })
    ));
    for event in [
        AlbumsEvent::CoverDropped {
            id,
            generation,
            token,
            reason: ente_media::DropReason::Budget,
        },
        AlbumsEvent::CoverDecoded {
            id,
            generation,
            token,
            result: Err(ente_media::DecodeError::TooLarge),
        },
    ] {
        assert!(
            advance(&mut state, event).is_empty(),
            "a late answer for the old token changes nothing"
        );
    }
}

#[test]
fn reload_cancels_covers_for_albums_leaving_the_overview() {
    // Round 2: the reload keep set holds only displayable albums. One visible album
    // turns `Hidden` with the same cover file while the rest are unchanged, so the
    // reload lands `Ready`: the hidden album's live decode cancels instead of being
    // carried, and unchanged covers keep their tokens.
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
    let live: Vec<(i64, u64, u64)> = match &state {
        AlbumsState::Ready(data) => data.covers.decoding(),
        _ => panic!("not ready"),
    };
    let (_, _, hidden_token) = *live.iter().find(|(id, _, _)| *id == 2).expect("album 2 decodes");
    let fx = advance(&mut state, AlbumsEvent::Reload);
    assert!(matches!(fx.as_slice(), [AlbumsEffect::Load { attempt: 1 }]));
    let changed: Vec<AlbumEntry> = fixture::mixed()
        .into_iter()
        .map(|mut album| {
            if album.id == 2 {
                album.kind = AlbumKind::Hidden;
            }
            album
        })
        .collect();
    let fx = advance(
        &mut state,
        AlbumsEvent::AlbumsLoaded {
            attempt: 1,
            albums: changed,
        },
    );
    assert!(matches!(&state, AlbumsState::Ready(_)), "the rest stays displayable");
    let mut cancels: Vec<(i64, u64)> = Vec::new();
    for effect in &fx {
        match effect {
            AlbumsEffect::CancelCovers { targets } => cancels.extend(targets.iter().copied()),
            AlbumsEffect::Rebuild | AlbumsEffect::Decode(_) => {}
            _ => panic!("a cover-file reload opens and paints nothing"),
        }
    }
    assert_eq!(cancels, vec![(2, hidden_token)], "the hidden decode cancels");
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    assert!(data.covers.get(&2).is_none(), "the hidden album keeps no entry");
    let mut kept: Vec<(i64, u64, u64)> = data.covers.decoding();
    kept.sort_unstable();
    let mut expected: Vec<(i64, u64, u64)> = live.into_iter().filter(|(id, _, _)| *id != 2).collect();
    expected.sort_unstable();
    assert_eq!(kept, expected, "unchanged covers keep their attempt identity");
}

#[test]
fn stale_load_answers_change_nothing() {
    // Wrong-attempt query answers are stale in every phase; only `Reload`/`Retry` mint
    // the next attempt. (Moved from `machine_tests` in the round-2 pass: the settled
    // `settled_lists_ignore_late_query_answers` pin below covers same-attempt answers.)
    let mut state = loading();
    let fx = advance(
        &mut state,
        AlbumsEvent::AlbumsLoaded {
            attempt: 1,
            albums: fixture::mixed(),
        },
    );
    assert!(fx.is_empty());
    assert!(matches!(state, AlbumsState::Loading { attempt: 0, .. }));
    let fx = advance(
        &mut state,
        AlbumsEvent::AlbumsFailed {
            attempt: 1,
            message: "late".into(),
        },
    );
    assert!(fx.is_empty());
    let mut failed = AlbumsState::Failed {
        attempt: 0,
        message: "down".into(),
        viewport: None,
        generation: 0,
        sort_by: SortBy::DEFAULT,
        visible: None,
    };
    let fx = advance(
        &mut failed,
        AlbumsEvent::AlbumsLoaded {
            attempt: 1,
            albums: fixture::mixed(),
        },
    );
    assert!(fx.is_empty());
    assert!(matches!(failed, AlbumsState::Failed { .. }));
}

#[test]
fn settled_lists_ignore_late_query_answers() {
    // Round 2: `Empty` and `Failed` keep their attempt only to mint the next load.
    // A delayed failure cannot turn `Empty` into `Failed`, nor a delayed success
    // refill `Failed` (or `Empty`) behind the shown state; only `Loading`
    // authorizes a reply.
    let mut state = loading();
    let fx = advance(
        &mut state,
        AlbumsEvent::AlbumsLoaded {
            attempt: 0,
            albums: fixture::hidden_only(),
        },
    );
    assert!(is_rebuild_only(&fx));
    assert!(matches!(&state, AlbumsState::Empty { attempt: 0, .. }));
    let fx = advance(
        &mut state,
        AlbumsEvent::AlbumsFailed {
            attempt: 0,
            message: "late".into(),
        },
    );
    assert!(fx.is_empty(), "a late failure cannot fail a settled Empty");
    assert!(matches!(&state, AlbumsState::Empty { attempt: 0, .. }));
    let fx = advance(
        &mut state,
        AlbumsEvent::AlbumsLoaded {
            attempt: 0,
            albums: fixture::mixed(),
        },
    );
    assert!(fx.is_empty(), "a late success cannot refill a settled Empty");
    assert!(matches!(&state, AlbumsState::Empty { attempt: 0, .. }));
    let fx = advance(&mut state, AlbumsEvent::Reload);
    assert!(matches!(
        fx.as_slice(),
        [AlbumsEffect::Load { attempt: 1 }, AlbumsEffect::Rebuild]
    ));
    assert!(matches!(&state, AlbumsState::Loading { attempt: 1, .. }));
    let fx = advance(
        &mut state,
        AlbumsEvent::AlbumsFailed {
            attempt: 1,
            message: "down".into(),
        },
    );
    assert!(is_rebuild_only(&fx));
    assert!(matches!(&state, AlbumsState::Failed { attempt: 1, .. }));
    let fx = advance(
        &mut state,
        AlbumsEvent::AlbumsLoaded {
            attempt: 1,
            albums: fixture::mixed(),
        },
    );
    assert!(fx.is_empty(), "a late success cannot refill a settled Failed");
    assert!(matches!(&state, AlbumsState::Failed { attempt: 1, .. }));
    let fx = advance(
        &mut state,
        AlbumsEvent::AlbumsFailed {
            attempt: 1,
            message: "again".into(),
        },
    );
    assert!(fx.is_empty(), "a duplicate failure changes nothing");
    assert!(matches!(&state, AlbumsState::Failed { attempt: 1, .. }));
    advance(&mut state, AlbumsEvent::Retry);
    let fx = advance(
        &mut state,
        AlbumsEvent::AlbumsLoaded {
            attempt: 2,
            albums: fixture::mixed(),
        },
    );
    assert!(is_rebuild_only(&fx));
    assert!(matches!(&state, AlbumsState::Ready(_)));
}
