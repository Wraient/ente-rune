//! Pins for the cross-model review findings on PR #119 (reload trigger and merge,
//! initial load, sort persistence, mapping contract, budget-drop synthesis, album
//! admission bound, net content width, visible rows carried through Empty/Failed).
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
    // id, target px) are unchanged, and cancel/admit only the delta.
    let (mut state, decoding_before, ready_before) = ready_with_settled_half();
    let reserved_before = match &state {
        AlbumsState::Ready(data) => data.covers.reserved,
        _ => panic!("not ready"),
    };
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
    let mut decoding = data.covers.decoding();
    decoding.sort_unstable();
    assert_eq!(decoding, decoding_before, "in-flight decodes keep their tokens");
    let mut ready: Vec<i64> = data
        .covers
        .entries
        .iter()
        .filter(|(_, cover)| matches!(cover.state, CoverState::Ready { .. }))
        .map(|(id, _)| *id)
        .collect();
    ready.sort_unstable();
    assert_eq!(ready, ready_before, "painted covers are kept");
    assert_eq!(data.covers.reserved, reserved_before);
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
        matches!(&state, AlbumsState::Ready(d) if d.attempt == 0),
        "minting stores nothing; only the answer advances the attempt"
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
    advance(
        &mut state,
        AlbumsEvent::AlbumsFailed {
            attempt: 1,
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
            attempt: 2,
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
    advance(
        &mut state,
        AlbumsEvent::AlbumsFailed {
            attempt: 3,
            message: "down".into(),
        },
    );
    assert!(matches!(
        &state,
        AlbumsState::Failed {
            attempt: 3,
            visible: Some(_),
            ..
        }
    ));
    advance(&mut state, AlbumsEvent::Retry);
    let fx = advance(
        &mut state,
        AlbumsEvent::AlbumsLoaded {
            attempt: 4,
            albums: fixture::mixed(),
        },
    );
    assert!(
        fx.iter().any(|e| matches!(e, AlbumsEffect::Decode(_))),
        "the post-failure refill re-admits too"
    );
}
