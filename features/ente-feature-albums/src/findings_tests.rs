//! Pins for the cross-model review findings on PR #119 (reload trigger and merge,
//! initial load, sort persistence, mapping contract, budget-drop synthesis, album
//! admission bound, net content width, visible rows carried through Empty/Failed,
//! reload into Empty cancelling kept decodes, cover-file changes, scrolled decodes).
#![forbid(unsafe_code)]

use super::fixture;
use super::machine::*;
use super::machine_tests::{is_rebuild_only, mine_ids, ready_mixed};
use crate::Albums;
use crate::layout::columns_for;

fn ready_with_settled_half() -> (AlbumsState, Vec<(i64, u64, u64)>, Vec<i64>) {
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
    assert!(!live.is_empty(), "visible covers are admitted");
    for (index, (id, generation, token)) in live.iter().enumerate() {
        if index % 2 != 0 {
            continue;
        }
        let image = ente_media::Rgba {
            width: 144,
            height: 144,
            pixels: vec![0u8; 144 * 144 * 4],
        };
        advance(
            &mut state,
            AlbumsEvent::CoverDecoded {
                id: *id,
                generation: *generation,
                token: *token,
                result: Ok(image),
            },
        );
    }
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    let mut decoding = data.covers.decoding();
    decoding.sort_unstable();
    let mut ready: Vec<i64> = data
        .covers
        .entries
        .iter()
        .filter(|(_, cover)| matches!(cover.state, CoverState::Ready { .. }))
        .map(|(id, _)| *id)
        .collect();
    ready.sort_unstable();
    assert!(!decoding.is_empty() && !ready.is_empty());
    (state, decoding, ready)
}

#[test]
fn identical_reload_keeps_covers_without_cancel_or_decode() {
    // F1: a reload rebuild must carry over painted covers whose (album id, cover file
    // id, target px) are unchanged, and cancel/admit only the delta. N3: decodes
    // scrolled away before the reload stay `Cancelling` with their reservation intact.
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
    // Settle every cover but albums 2 (Mine tile row only) and 6 (Mine tile row 2
    // and the SharedByMe row): showing only rows 0..2 then parks 6 as `Cancelling`
    // — shares list under Mine and their own group, so the last row alone hides
    // nothing — while 2 keeps decoding and the settled rows stay painted.
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    let live: Vec<(i64, u64, u64)> = data.covers.decoding();
    assert_eq!(live.len(), 9, "every cover with a file is admitted");
    // Keep each settled cover's painted handle: a reload that replaces a `Ready`
    // cover's `Pixels` with an empty handle while keeping its state and charge would
    // still pass the id and reservation checks below, but the view would have no
    // pixels to show (round-2 review).
    let mut handles: std::collections::HashMap<i64, String> = std::collections::HashMap::new();
    for &(id, generation, token) in &live {
        if id == 2 || id == 6 {
            continue;
        }
        let image = ente_media::Rgba {
            width: 144,
            height: 144,
            pixels: vec![0u8; 144 * 144 * 4],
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
        let pixels = fx
            .iter()
            .find_map(|effect| match effect {
                AlbumsEffect::Paint { pixels, .. } => Some(pixels.clone()),
                _ => None,
            })
            .expect("settling a decode paints its handle");
        handles.insert(id, format!("{pixels:?}"));
    }
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    let LayoutState::Measured(layout) = &data.layout else {
        panic!("measured");
    };
    assert!(layout.rows.len() > 2, "scrolling needs more than two rows");
    let mut decoding: Vec<(i64, u64, u64)> = data.covers.decoding();
    decoding.sort_unstable();
    assert_eq!(decoding.len(), 2, "only albums 2 and 6 are still decoding");
    assert!(decoding.iter().all(|(id, _, _)| *id == 2 || *id == 6));
    // Show only the header and first tile row: album 6 leaves every row it renders
    // in, album 2 stays on screen.
    advance(&mut state, AlbumsEvent::VisibleRows(0..2));
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    let mut cancelling: Vec<(i64, u64)> = data
        .covers
        .entries
        .iter()
        .filter_map(|(id, cover)| match cover.state {
            CoverState::Cancelling { token, .. } => Some((*id, token)),
            CoverState::Absent
            | CoverState::Fetching { .. }
            | CoverState::Decoding { .. }
            | CoverState::Ready { .. }
            | CoverState::Failed => None,
        })
        .collect();
    cancelling.sort_unstable();
    assert_eq!(cancelling.len(), 1, "only the off-screen decode parks");
    assert_eq!(cancelling[0].0, 6, "album 6 leaves every row it renders in");
    assert_eq!(
        cancelling[0].1,
        decoding.iter().find(|(id, _, _)| *id == 6).expect("album 6 decodes").2,
        "the parked decode keeps its token"
    );
    let mut decoding_left: Vec<(i64, u64, u64)> = data.covers.decoding();
    decoding_left.sort_unstable();
    assert_eq!(decoding_left.len(), 1, "album 2 keeps decoding on screen");
    assert_eq!(decoding_left[0].0, 2);
    let mut ready_before: Vec<i64> = data
        .covers
        .entries
        .iter()
        .filter(|(_, cover)| matches!(cover.state, CoverState::Ready { .. }))
        .map(|(id, _)| *id)
        .collect();
    ready_before.sort_unstable();
    assert!(!ready_before.is_empty(), "the settled rows are painted");
    let reserved_before = data.covers.reserved;
    let fx = advance(&mut state, AlbumsEvent::Reload);
    assert!(matches!(fx.as_slice(), [AlbumsEffect::Load { attempt: 1 }]));
    let fx = advance(
        &mut state,
        AlbumsEvent::AlbumsLoaded {
            attempt: 1,
            albums: fixture::mixed(),
        },
    );
    assert!(
        is_rebuild_only(&fx),
        "an identical reload repaints but cancels and admits nothing"
    );
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    let mut decoding_after: Vec<(i64, u64, u64)> = data.covers.decoding();
    decoding_after.sort_unstable();
    assert_eq!(decoding_after, decoding_left, "the on-screen decode keeps its token");
    let mut cancelling_after: Vec<(i64, u64)> = data
        .covers
        .entries
        .iter()
        .filter_map(|(id, cover)| match cover.state {
            CoverState::Cancelling { token, .. } => Some((*id, token)),
            CoverState::Absent
            | CoverState::Fetching { .. }
            | CoverState::Decoding { .. }
            | CoverState::Ready { .. }
            | CoverState::Failed => None,
        })
        .collect();
    cancelling_after.sort_unstable();
    assert_eq!(
        cancelling_after, cancelling,
        "carried Cancelling entries stay Cancelling"
    );
    let mut ready_after: Vec<i64> = data
        .covers
        .entries
        .iter()
        .filter(|(_, cover)| matches!(cover.state, CoverState::Ready { .. }))
        .map(|(id, _)| *id)
        .collect();
    ready_after.sort_unstable();
    assert_eq!(ready_after, ready_before, "painted covers are kept");
    for id in &ready_after {
        let kept = data.covers.get(id).map(|cover| format!("{:?}", cover.pixels));
        assert_eq!(
            kept.as_ref(),
            handles.get(id),
            "the kept cover still names its painted handle"
        );
    }
    assert_eq!(
        data.covers.reserved, reserved_before,
        "carried entries keep their reservation"
    );
}

#[test]
fn reload_into_empty_cancels_kept_inflight_decodes() {
    // N1: a reload that lands in `Empty` discards the carried covers, so kept
    // in-flight decodes must still name their cancel targets.
    let (mut state, decoding_before, _) = ready_with_settled_half();
    assert_eq!(decoding_before.len(), 4, "half the covers are still decoding");
    let mut expected: Vec<(i64, u64)> = decoding_before.iter().map(|(id, _, token)| (*id, *token)).collect();
    expected.sort_unstable();
    let hidden_same: Vec<AlbumEntry> = fixture::mixed()
        .into_iter()
        .map(|mut album| {
            album.kind = AlbumKind::Hidden;
            album
        })
        .collect();
    let fx = advance(&mut state, AlbumsEvent::Reload);
    assert!(matches!(fx.as_slice(), [AlbumsEffect::Load { attempt: 1 }]));
    let fx = advance(
        &mut state,
        AlbumsEvent::AlbumsLoaded {
            attempt: 1,
            albums: hidden_same,
        },
    );
    assert!(matches!(state, AlbumsState::Empty { attempt: 1, .. }));
    let mut cancels: Vec<(i64, u64)> = Vec::new();
    let mut rebuilds = 0;
    for effect in &fx {
        match effect {
            AlbumsEffect::CancelCovers { targets } => cancels.extend(targets.iter().copied()),
            AlbumsEffect::Rebuild => rebuilds += 1,
            AlbumsEffect::Load { .. }
            | AlbumsEffect::OpenAlbum(_)
            | AlbumsEffect::Decode(_)
            | AlbumsEffect::Paint { .. } => {
                panic!("a reload into Empty admits nothing")
            }
            AlbumsEffect::RequestCovers { .. } | AlbumsEffect::CancelFetches { .. } => {
                panic!("a fixture reload never fetches")
            }
        }
    }
    cancels.sort_unstable();
    assert_eq!(cancels, expected, "kept in-flight decodes are cancelled");
    assert_eq!(rebuilds, 1, "the empty grid still repaints");
}

#[test]
fn reload_with_changed_cover_files_cancels_only_the_decoding_one() {
    // N2: the reload merge keys on (album id, cover file id). A changed cover file
    // drops the old entry, so a dropped decode names its cancel and both changed
    // albums decode again; keying on album id alone would keep both silently.
    let (mut state, decoding_before, ready_before) = ready_with_settled_half();
    let (changed_decoding, old_token) = (decoding_before[0].0, decoding_before[0].2);
    let changed_ready = ready_before[0];
    assert_ne!(changed_decoding, changed_ready);
    let changed: Vec<AlbumEntry> = fixture::mixed()
        .into_iter()
        .map(|mut album| {
            if album.id == changed_decoding || album.id == changed_ready {
                let file = album.cover_file_id.expect("changed albums have covers");
                album.cover_file_id = Some(file + 500_000);
            }
            album
        })
        .collect();
    let fx = advance(&mut state, AlbumsEvent::Reload);
    assert!(matches!(fx.as_slice(), [AlbumsEffect::Load { attempt: 1 }]));
    let fx = advance(
        &mut state,
        AlbumsEvent::AlbumsLoaded {
            attempt: 1,
            albums: changed,
        },
    );
    assert!(matches!(state, AlbumsState::Ready(_)));
    let mut cancels: Vec<(i64, u64)> = Vec::new();
    let mut decodes: Vec<(i64, u64, u64)> = Vec::new();
    for effect in &fx {
        match effect {
            AlbumsEffect::CancelCovers { targets } => cancels.extend(targets.iter().copied()),
            AlbumsEffect::Decode(job) => match job.source {
                ente_media::JobSource::Synthetic { seed } => decodes.push((job.id, job.token, seed)),
                ente_media::JobSource::Encoded(_) => panic!("covers decode synthetic thumbnails"),
            },
            AlbumsEffect::Rebuild => {}
            AlbumsEffect::Load { .. } | AlbumsEffect::OpenAlbum(_) | AlbumsEffect::Paint { .. } => {
                panic!("a cover-file reload opens nothing and paints nothing yet")
            }
            AlbumsEffect::RequestCovers { .. } | AlbumsEffect::CancelFetches { .. } => {
                panic!("a fixture reload never fetches")
            }
        }
    }
    assert_eq!(cancels, vec![(changed_decoding, old_token)]);
    assert_eq!(decodes.len(), 2, "both changed covers decode again");
    let mut decoded_ids: Vec<i64> = decodes.iter().map(|(id, _, _)| *id).collect();
    decoded_ids.sort_unstable();
    let mut expected_ids = vec![changed_decoding, changed_ready];
    expected_ids.sort_unstable();
    assert_eq!(decoded_ids, expected_ids);
    for (id, token, seed) in &decodes {
        assert_eq!(
            *seed,
            (*id as u64) * 1000 + 7 + 500_000,
            "the new cover file seeds the decode"
        );
        if *id == changed_decoding {
            assert_ne!(*token, old_token, "the dropped decode restarts with a fresh token");
        }
    }
}

#[test]
fn reload_mints_the_attempt_and_ready_rejects_stale_or_duplicate_answers() {
    // F2: only `Reload` mints a reload attempt; `Ready` rejects stale or duplicate answers.
    let mut loading = AlbumsState::Loading {
        attempt: 0,
        viewport: None,
        generation: 0,
        sort_by: SortBy::DEFAULT,
        visible: None,
    };
    assert!(
        advance(&mut loading, AlbumsEvent::Reload).is_empty(),
        "no second flight while a load is outstanding"
    );
    let mut state = ready_mixed();
    let fx = advance(&mut state, AlbumsEvent::Reload);
    assert!(matches!(fx.as_slice(), [AlbumsEffect::Load { attempt: 1 }]));
    assert!(
        matches!(
            &state,
            AlbumsState::Ready(d)
                if d.attempt == 0 && d.reload == ReloadState::InFlight { attempt: 1 }
        ),
        "minting remembers the reload attempt; the shown list's attempt is unchanged"
    );
    let fx = advance(
        &mut state,
        AlbumsEvent::AlbumsLoaded {
            attempt: 0,
            albums: fixture::shared_only(),
        },
    );
    assert!(fx.is_empty(), "a duplicate of the producing answer changes nothing");
    assert!(matches!(&state, AlbumsState::Ready(d) if d.attempt == 0));
    let fx = advance(
        &mut state,
        AlbumsEvent::AlbumsLoaded {
            attempt: 1,
            albums: fixture::shared_only(),
        },
    );
    assert!(fx.iter().any(|e| matches!(e, AlbumsEffect::Rebuild)));
    assert!(matches!(&state, AlbumsState::Ready(d) if d.attempt == 1));
    let fx = advance(
        &mut state,
        AlbumsEvent::AlbumsLoaded {
            attempt: 1,
            albums: fixture::mixed(),
        },
    );
    assert!(fx.is_empty(), "a duplicate of the consumed answer changes nothing");
    assert_eq!(mine_ids(&state), vec![21, 22, 23]);
    advance(&mut state, AlbumsEvent::Reload);
    let fx = advance(
        &mut state,
        AlbumsEvent::AlbumsLoaded {
            attempt: 1,
            albums: fixture::mixed(),
        },
    );
    assert!(fx.is_empty(), "a superseded reload answer changes nothing");
    let fx = advance(
        &mut state,
        AlbumsEvent::AlbumsLoaded {
            attempt: 2,
            albums: fixture::mixed(),
        },
    );
    assert!(fx.iter().any(|e| matches!(e, AlbumsEffect::Rebuild)));
    assert!(matches!(&state, AlbumsState::Ready(d) if d.attempt == 2));
}

#[test]
fn initial_load_emits_the_first_query() {
    // F3: production starts `Loading` until the engine query slice feeds `AlbumsLoaded`;
    // the shell runs this `Load { attempt: 0 }` first.
    let albums = Albums::loading();
    assert!(matches!(
        albums.initial_load().as_slice(),
        [AlbumsEffect::Load { attempt: 0 }]
    ));
    let settled = Albums::fixture_mixed();
    assert!(settled.initial_load().is_empty());
}

#[test]
fn sort_choice_persists_in_every_phase() {
    // F4: Electron persists the sort in a preference outside the list
    // (`use-gallery-preferences.ts:28-29`), so a pre-load choice is kept, not dropped.
    let mut state = AlbumsState::Loading {
        attempt: 0,
        viewport: None,
        generation: 0,
        sort_by: SortBy::DEFAULT,
        visible: None,
    };
    assert!(advance(&mut state, AlbumsEvent::ChangeSort(SortBy::CreatedDesc)).is_empty());
    advance(
        &mut state,
        AlbumsEvent::AlbumsLoaded {
            attempt: 0,
            albums: fixture::mixed(),
        },
    );
    assert!(matches!(&state, AlbumsState::Ready(d) if d.sort_by == SortBy::CreatedDesc));
    advance(&mut state, AlbumsEvent::Reload);
    advance(
        &mut state,
        AlbumsEvent::AlbumsLoaded {
            attempt: 1,
            albums: fixture::hidden_only(),
        },
    );
    assert!(matches!(
        &state,
        AlbumsState::Empty {
            sort_by: SortBy::CreatedDesc,
            ..
        }
    ));
    advance(&mut state, AlbumsEvent::ChangeSort(SortBy::NameAsc));
    assert!(matches!(
        &state,
        AlbumsState::Empty {
            sort_by: SortBy::NameAsc,
            ..
        }
    ));
    // A settled list ignores late answers for its stored attempt: only a new load
    // authorizes the next reply (round-2 review).
    advance(&mut state, AlbumsEvent::Reload);
    assert!(matches!(state, AlbumsState::Loading { attempt: 2, .. }));
    advance(
        &mut state,
        AlbumsEvent::AlbumsFailed {
            attempt: 2,
            message: "down".into(),
        },
    );
    assert!(matches!(
        &state,
        AlbumsState::Failed {
            sort_by: SortBy::NameAsc,
            ..
        }
    ));
    advance(&mut state, AlbumsEvent::Retry);
    advance(
        &mut state,
        AlbumsEvent::AlbumsLoaded {
            attempt: 3,
            albums: fixture::mixed(),
        },
    );
    assert!(matches!(&state, AlbumsState::Ready(d) if d.sort_by == SortBy::NameAsc));
}

#[test]
fn pinned_favourite_sorts_as_pinned_not_favourites() {
    // F5: the summary assigns `favorites` (8) then the pinned magic-metadata order
    // overwrites it with `pinned` (7) (`reducer.ts:1006-1017`); the kind priority matches.
    let albums = vec![
        AlbumEntry {
            id: 1,
            name: "Zulu".into(),
            file_count: 1,
            cover_file_id: None,
            kind: AlbumKind::Favourites,
            pinned: false,
            updated_us: Some(10),
        },
        AlbumEntry {
            id: 2,
            name: "Alpha".into(),
            file_count: 1,
            cover_file_id: None,
            kind: AlbumKind::Favourites,
            pinned: true,
            updated_us: Some(10),
        },
        AlbumEntry {
            id: 3,
            name: "Mike".into(),
            file_count: 1,
            cover_file_id: None,
            kind: AlbumKind::Album,
            pinned: false,
            updated_us: Some(10),
        },
    ];
    let mut state = AlbumsState::Loading {
        attempt: 0,
        viewport: None,
        generation: 0,
        sort_by: SortBy::DEFAULT,
        visible: None,
    };
    advance(&mut state, AlbumsEvent::AlbumsLoaded { attempt: 0, albums });
    advance(&mut state, AlbumsEvent::ChangeSort(SortBy::NameAsc));
    assert_eq!(mine_ids(&state), vec![1, 2, 3]);
}

#[test]
fn refused_submit_synthesized_as_a_budget_drop_fails_the_cover() {
    // F6: the pool services answer every admitted `Decode`, even a refused submit
    // (`SubmitError::Full`/`TooLarge`, `pool.rs:155-167`): they synthesize
    // `CoverDropped { reason: Budget }` so the cover fails closed instead of wedging
    // in `Decoding` for a mount that never answers.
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

fn many_albums(count: usize) -> Vec<AlbumEntry> {
    (1..=count as i64)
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

#[test]
fn album_list_over_the_bound_fails_explicitly() {
    // F7: the album list is bounded at admission; an overflow is an explicit `Failed`,
    // never a silent truncation (checklist #14), and `Retry` re-runs the same load.
    let mut state = AlbumsState::Loading {
        attempt: 0,
        viewport: None,
        generation: 0,
        sort_by: SortBy::DEFAULT,
        visible: None,
    };
    let fx = advance(
        &mut state,
        AlbumsEvent::AlbumsLoaded {
            attempt: 0,
            albums: many_albums(MAX_ALBUMS + 1),
        },
    );
    assert!(is_rebuild_only(&fx));
    assert!(
        matches!(&state, AlbumsState::Failed { attempt: 0, .. }),
        "an oversized list fails instead of building unbounded rows"
    );
    let fx = advance(&mut state, AlbumsEvent::Retry);
    assert!(matches!(
        fx.as_slice(),
        [AlbumsEffect::Load { attempt: 1 }, AlbumsEffect::Rebuild]
    ));
    let mut boundary = AlbumsState::Loading {
        attempt: 0,
        viewport: None,
        generation: 0,
        sort_by: SortBy::DEFAULT,
        visible: None,
    };
    advance(
        &mut boundary,
        AlbumsEvent::AlbumsLoaded {
            attempt: 0,
            albums: many_albums(MAX_ALBUMS),
        },
    );
    assert!(matches!(boundary, AlbumsState::Ready(_)), "exactly the bound loads");
    // A background reload that overflows keeps the shown list, like any failed reload.
    let mut shown = ready_mixed();
    advance(&mut shown, AlbumsEvent::Reload);
    let fx = advance(
        &mut shown,
        AlbumsEvent::AlbumsLoaded {
            attempt: 1,
            albums: many_albums(MAX_ALBUMS + 1),
        },
    );
    assert!(fx.is_empty());
    assert!(matches!(&shown, AlbumsState::Ready(d) if d.attempt == 0));
}

#[test]
fn columns_use_the_net_content_width() {
    // F8: `AlbumsOverview.tsx:191-196` subtracts the scrollbar before dividing the width,
    // so `Resized.width` carries the net content width. A 15 pt scrollbar flips six
    // columns to five at the 140/22 grid.
    assert_eq!(columns_for(949.0, 140.0, 22.0), 5);
    assert_eq!(columns_for(964.0, 140.0, 22.0), 6);
}

#[test]
fn empty_and_failed_carry_the_visible_rows_for_refill() {
    // F9: `Empty`/`Failed` (and the `Loading` between them) keep the reported rows, so a
    // refill re-admits covers without waiting for a new `VisibleRows` report.
    let mut state = ready_mixed();
    advance(
        &mut state,
        AlbumsEvent::Resized {
            width: 1000.0,
            scale: 1.0,
            narrow: false,
        },
    );
    advance(&mut state, AlbumsEvent::VisibleRows(0..5));
    advance(&mut state, AlbumsEvent::Reload);
    advance(
        &mut state,
        AlbumsEvent::AlbumsLoaded {
            attempt: 1,
            albums: fixture::hidden_only(),
        },
    );
    assert!(matches!(
        &state,
        AlbumsState::Empty {
            attempt: 1,
            visible: Some(_),
            ..
        }
    ));
    advance(&mut state, AlbumsEvent::Reload);
    let fx = advance(
        &mut state,
        AlbumsEvent::AlbumsLoaded {
            attempt: 2,
            albums: fixture::mixed(),
        },
    );
    assert!(
        fx.iter().any(|e| matches!(e, AlbumsEffect::Decode(_))),
        "the refill re-admits the carried rows"
    );
    advance(&mut state, AlbumsEvent::Reload);
    advance(
        &mut state,
        AlbumsEvent::AlbumsLoaded {
            attempt: 3,
            albums: fixture::hidden_only(),
        },
    );
    // A settled list ignores late answers: the failure for the settled attempt changes
    // nothing until a new load mints the next attempt (round-2 review).
    let fx = advance(
        &mut state,
        AlbumsEvent::AlbumsFailed {
            attempt: 3,
            message: "down".into(),
        },
    );
    assert!(fx.is_empty(), "a late failure for the settled attempt changes nothing");
    assert!(matches!(
        &state,
        AlbumsState::Empty {
            attempt: 3,
            visible: Some(_),
            ..
        }
    ));
    advance(&mut state, AlbumsEvent::Reload);
    advance(
        &mut state,
        AlbumsEvent::AlbumsFailed {
            attempt: 4,
            message: "down".into(),
        },
    );
    assert!(matches!(
        &state,
        AlbumsState::Failed {
            attempt: 4,
            visible: Some(_),
            ..
        }
    ));
    advance(&mut state, AlbumsEvent::Retry);
    let fx = advance(
        &mut state,
        AlbumsEvent::AlbumsLoaded {
            attempt: 5,
            albums: fixture::mixed(),
        },
    );
    assert!(
        fx.iter().any(|e| matches!(e, AlbumsEffect::Decode(_))),
        "the post-failure refill re-admits too"
    );
}
