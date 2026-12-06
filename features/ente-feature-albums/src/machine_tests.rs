//! Behavioural pins for the albums state machine, all against labelled fixtures.
//! Each test names the mutation that must make it fail (verified in the PR's mutation
//! table); an unproven pin is listed as unverified.
#![forbid(unsafe_code)]

use super::fixture;
use super::machine::*;
use crate::covers::{MAX_COVER_BYTES, MAX_COVER_ENTRIES};

fn ready_mixed() -> AlbumsState {
    let mut state = AlbumsState::Loading {
        attempt: 0,
        viewport: None,
        generation: 0,
    };
    // A fresh load paints the grid: the phase change emits `Rebuild`.
    let fx = advance(
        &mut state,
        AlbumsEvent::AlbumsLoaded {
            attempt: 0,
            albums: fixture::mixed(),
        },
    );
    assert!(is_rebuild_only(&fx), "a fresh load paints the grid");
    assert!(matches!(state, AlbumsState::Ready(_)), "mixed fixture is displayable");
    state
}

fn mine_ids(state: &AlbumsState) -> Vec<i64> {
    section_ids(state, Section::Mine)
}

fn section_ids(state: &AlbumsState, section: Section) -> Vec<i64> {
    let AlbumsState::Ready(data) = state else {
        panic!("not ready");
    };
    data.sections
        .iter()
        .find(|list| list.section == section)
        .expect("section present")
        .indices
        .iter()
        .map(|index| data.albums[*index].id)
        .collect()
}

fn is_rebuild_only(fx: &[AlbumsEffect]) -> bool {
    fx.len() == 1 && matches!(fx[0], AlbumsEffect::Rebuild)
}

#[test]
fn sections_group_albums_by_kind() {
    // `album-filters.ts`: owned albums land in "Ente", outgoing/duplicates in shared,
    // incoming in received.
    let state = ready_mixed();
    assert_eq!(mine_ids(&state), vec![1, 10, 2, 3, 4, 9]);
    assert_eq!(section_ids(&state, Section::SharedByMe), vec![5, 6]);
    assert_eq!(section_ids(&state, Section::SharedWithYou), vec![7, 8]);
}

#[test]
fn default_sort_is_updated_desc_with_favourites_first() {
    // Default `updation-time-desc` (`use-gallery-preferences.ts:29`); Favourites sorts
    // first by priority 8, the pinned board next by priority 7, then newest first.
    let state = ready_mixed();
    assert_eq!(mine_ids(&state), vec![1, 10, 2, 3, 4, 9]);
}

#[test]
fn empty_favourites_and_hidden_load_empty() {
    // The `ente` filter drops `userFavorites` with no files; hidden collections never reach
    // the overview, so neither fixture album is displayable.
    let mut state = AlbumsState::Loading {
        attempt: 0,
        viewport: None,
        generation: 0,
    };
    let fx = advance(
        &mut state,
        AlbumsEvent::AlbumsLoaded {
            attempt: 0,
            albums: fixture::hidden_only(),
        },
    );
    assert!(is_rebuild_only(&fx), "reaching Empty repaints the screen");
    assert!(matches!(state, AlbumsState::Empty { .. }));
}

#[test]
fn uncategorized_groups_with_mine_and_hidden_has_no_section() {
    let state = ready_mixed();
    assert!(
        mine_ids(&state).contains(&4),
        "Uncategorized stays visible with the owned albums"
    );
    // The kind exists for the engine mapping, but the overview hides it.
    assert_eq!(AlbumKind::Hidden.section(), None);
}

#[test]
fn tile_press_emits_open_album_for_known_ids_only() {
    let mut state = ready_mixed();
    let fx = advance(&mut state, AlbumsEvent::SelectAlbum(5));
    assert_eq!(fx.len(), 1);
    assert!(matches!(fx[0], AlbumsEffect::OpenAlbum(5)));
    // Handlers find their item by id, never by index: an unknown id emits nothing.
    let fx = advance(&mut state, AlbumsEvent::SelectAlbum(999));
    assert!(fx.is_empty());
}

#[test]
fn stale_load_answers_change_nothing() {
    let mut state = AlbumsState::Loading {
        attempt: 0,
        viewport: None,
        generation: 0,
    };
    let fx = advance(
        &mut state,
        AlbumsEvent::AlbumsLoaded {
            attempt: 1,
            albums: fixture::mixed(),
        },
    );
    assert!(fx.is_empty());
    assert!(matches!(
        state,
        AlbumsState::Loading {
            attempt: 0,
            viewport: None,
            generation: 0
        }
    ));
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
fn stale_cover_answers_change_nothing() {
    let mut state = ready_mixed();
    // No viewport was reported, so nothing is admitted and stray answers are no-ops.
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
    // An answer for a live attempt but the wrong token is equally stale: the admitted
    // attempt keeps decoding and nothing is emitted.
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
fn a_load_landing_without_a_fresh_resize_still_lays_out() {
    // The viewport outlives the phase states (like the gallery's layout outliving its
    // feed states): a load that lands after a resize must measure without waiting for
    // another one.
    let mut state = AlbumsState::Loading {
        attempt: 0,
        viewport: None,
        generation: 0,
    };
    advance(
        &mut state,
        AlbumsEvent::Resized {
            width: 1000.0,
            scale: 1.0,
            narrow: false,
        },
    );
    advance(
        &mut state,
        AlbumsEvent::AlbumsLoaded {
            attempt: 0,
            albums: fixture::mixed(),
        },
    );
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    assert!(
        matches!(data.layout, LayoutState::Measured(_)),
        "the stored viewport lays the new list out"
    );
}

#[test]
fn retry_after_failure_loads_with_a_fresh_attempt() {
    let mut state = AlbumsState::Failed {
        attempt: 0,
        message: "down".into(),
        viewport: None,
        generation: 0,
    };
    let fx = advance(&mut state, AlbumsEvent::Retry);
    assert!(is_rebuild_only(&fx));
    assert!(matches!(state, AlbumsState::Loading { attempt: 1, .. }));
    // The failed attempt's own late answer no longer matches.
    let fx = advance(
        &mut state,
        AlbumsEvent::AlbumsFailed {
            attempt: 0,
            message: "stale".into(),
        },
    );
    assert!(fx.is_empty());
    assert!(matches!(state, AlbumsState::Loading { attempt: 1, .. }));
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
    advance(&mut state, AlbumsEvent::VisibleRows(0..100));
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    assert!(!data.covers.decoding().is_empty(), "visible covers are admitted");
    let fx = advance(
        &mut state,
        AlbumsEvent::AlbumsLoaded {
            attempt: 0,
            albums: fixture::shared_only(),
        },
    );
    assert!(fx.iter().any(|effect| matches!(effect, AlbumsEffect::Rebuild)));
    assert!(
        fx.iter()
            .any(|effect| matches!(effect, AlbumsEffect::CancelCovers { .. }))
    );
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    assert!(data.covers.decoding().is_empty(), "reload drops every cover handle");
    assert!(section_ids(&state, Section::Mine).is_empty());
    assert_eq!(section_ids(&state, Section::SharedWithYou), vec![21, 22, 23]);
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
    // Our own cancel retires the attempt without failing it: the entry goes back to
    // Absent and releases its reservation. The step tail re-admits it immediately
    // because the cover is still visible, with a fresh token.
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
    // A saturated pool fails the cover closed; the next answer for it is stale.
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
    // A cancelled decode releases its reservation and goes back to Absent (never Failed:
    // the pool did not reject anything); returning to the cover re-admits it.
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
    // Scroll away: the decode is cancelled.
    let fx = advance(&mut state, AlbumsEvent::VisibleRows(100000..100010));
    assert!(
        fx.iter().any(|effect| matches!(
            effect,
            AlbumsEffect::CancelCovers { targets } if targets.iter().any(|(live, _)| *live == id)
        )),
        "scrolling away cancels the in-flight decode"
    );
    // The cancellation report retires the attempt instead of failing it. The tail
    // re-cancels the other still-decoding offscreen covers, so only the retired
    // entry's state is asserted: Absent with its reservation released.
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
    // Scroll back: the cover is re-admitted with a fresh token, and the late answer to
    // the retired attempt changes nothing.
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
fn full_covers_evict_offscreen_ready_ones_before_refusing() {
    // Fill the byte cap with decoded covers, then scroll on: offscreen Ready covers are
    // evicted (handles released) until the new visible covers fit; nothing is refused
    // and visible covers are never evicted.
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
    // Every cover is wanted at once, so admission runs into the byte cap and stops with
    // less than one cover of headroom: afterwards nothing new fits without evicting.
    advance(&mut state, AlbumsEvent::VisibleRows(0..100));
    // Covers decode at the 144 px step (140 pt tile at scale 1).
    let target = 144u32;
    let cost = target as usize * target as usize * 4;
    // Decode every admitted cover through the machine (as the pool services would).
    loop {
        let batch: Vec<(i64, u64, u64)> = match &state {
            AlbumsState::Ready(data) => data.covers.decoding(),
            _ => panic!("not ready"),
        };
        if batch.is_empty() {
            break;
        }
        for (id, generation, token) in batch {
            let image = ente_media::Rgba {
                width: target,
                height: target,
                pixels: vec![0u8; cost],
            };
            advance(
                &mut state,
                AlbumsEvent::CoverDecoded {
                    id,
                    generation,
                    token,
                    result: Ok(image),
                },
            );
        }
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
    assert!(!ready_before.is_empty());
    assert!(
        data.covers.reserved + cost > MAX_COVER_BYTES,
        "less than one cover of headroom is left"
    );
    // Scroll to the head rows, whose covers were never admitted (admission visits ids
    // ascending while the sort runs descending): nothing new fits, so admission must
    // evict offscreen Ready covers first.
    advance(&mut state, AlbumsEvent::VisibleRows(1..5));
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    assert!(
        !data.covers.decoding().is_empty(),
        "new covers are admitted, not refused"
    );
    assert!(data.covers.reserved <= MAX_COVER_BYTES, "byte bound holds");
    assert!(
        data.covers
            .decoding()
            .iter()
            .any(|(id, _, _)| !ready_before.contains(id)),
        "admission made room by evicting"
    );
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    assert!(
        ready_before.iter().any(|id| !matches!(
            data.covers.get(id).map(|cover| &cover.state),
            Some(CoverState::Ready { .. })
        )),
        "an offscreen Ready cover was evicted"
    );
}

#[test]
fn tile_size_change_rebuilds_without_a_column_change() {
    // 800 pt wide and 600 pt narrow both fit five columns, but the tile drops from 140
    // to 104: the layout is replaced, so the view must repaint.
    let mut state = ready_mixed();
    advance(
        &mut state,
        AlbumsEvent::Resized {
            width: 800.0,
            scale: 1.0,
            narrow: false,
        },
    );
    let fx = advance(
        &mut state,
        AlbumsEvent::Resized {
            width: 600.0,
            scale: 1.0,
            narrow: true,
        },
    );
    assert!(is_rebuild_only(&fx));
}

#[test]
fn late_answers_from_before_a_reload_cannot_match() {
    // The generation fences every reload: a predecessor's late decode or drop reports the
    // old generation and changes nothing in the replacement list.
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
    // Reload the same list, so only the generation distinguishes the replacement covers.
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
    // Regression probe (agent-protocols #2): no timers, no re-requests, no loops. A
    // thousand identical failures and stale answers leave the machine terminal-quiet.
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
    // Checklist #21: hitting a cap stops admission; the rest stay placeholders and no
    // budget is exceeded. At full scale the byte cap binds first (~603 covers at the
    // 144 px step); at the smallest step the entry cap binds first instead.
    for (narrow, scale, count) in [(false, 1.0, 2100i64), (true, 0.5, 3000i64)] {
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
        assert!(data.covers.reserved <= MAX_COVER_BYTES, "byte bound holds");
        assert!(admitted < count as usize, "the caps leave the rest as placeholders");
    }
}

#[test]
fn transition_table_covers_every_state_event_pair() {
    // Totality smoke: every state × event pair advances without panicking. Behaviour is
    // pinned by the tests above; this pins that the table stays total as variants grow.
    fn events() -> Vec<AlbumsEvent> {
        vec![
            AlbumsEvent::AlbumsLoaded {
                attempt: 0,
                albums: fixture::mixed(),
            },
            AlbumsEvent::AlbumsFailed {
                attempt: 0,
                message: "x".into(),
            },
            AlbumsEvent::Retry,
            AlbumsEvent::SelectAlbum(1),
            AlbumsEvent::Resized {
                width: 1000.0,
                scale: 1.0,
                narrow: false,
            },
            AlbumsEvent::VisibleRows(0..3),
            AlbumsEvent::CoverDecoded {
                id: 1,
                generation: 0,
                token: 0,
                result: Err(ente_media::DecodeError::TooLarge),
            },
            AlbumsEvent::CoverDropped {
                id: 1,
                generation: 0,
                token: 0,
                reason: ente_media::DropReason::Stale,
            },
        ]
    }
    for initial in ["loading", "ready", "empty", "failed"] {
        for event in events() {
            let mut state = match initial {
                "loading" => AlbumsState::Loading {
                    attempt: 0,
                    viewport: None,
                    generation: 0,
                },
                "ready" => ready_mixed(),
                "empty" => AlbumsState::Empty {
                    attempt: 0,
                    viewport: None,
                    generation: 0,
                },
                _ => AlbumsState::Failed {
                    attempt: 0,
                    message: "down".into(),
                    viewport: None,
                    generation: 0,
                },
            };
            let _ = advance(&mut state, event);
        }
    }
}
