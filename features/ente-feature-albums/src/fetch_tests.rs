//! Real cover-fetch path pins (issue #134): engine admission, fetch answers through the
//! `Command::RequestThumbnails` pipeline, generation/token fencing and fail-closed
//! overload. These drive `advance_with` with [`CoverSource::Engine`] and realistic ids,
//! generations and tokens minted by the admission itself — never hand-built states.
//!
//! Fixture scenes stay synthetic: they run the default [`advance`] path, pinned by the
//! existing cover tests.
#![forbid(unsafe_code)]

use super::fixture;
use super::machine::{
    AlbumsEffect, AlbumsEvent, AlbumsState, CoverFetch, CoverSource, CoverState, SortBy, advance_with,
};
use crate::covers::{MAX_COVER_BYTES, MAX_COVER_ENTRIES};

/// A realistic non-zero engine generation, as read from a linked handle after fences.
const ENGINE_GEN: u64 = 3;

/// Ready on the engine path: the same fixture list production loads, admitted at the
/// given engine generation.
fn ready_engine(engine_generation: u64) -> AlbumsState {
    let mut state = AlbumsState::Loading {
        attempt: 0,
        viewport: None,
        generation: 0,
        sort_by: SortBy::DEFAULT,
        visible: None,
    };
    let fx = advance_with(
        &mut state,
        AlbumsEvent::AlbumsLoaded {
            attempt: 0,
            albums: fixture::mixed(),
        },
        CoverSource::Engine,
        engine_generation,
    );
    assert!(matches!(state, AlbumsState::Ready(_)));
    assert!(fx.iter().any(|effect| matches!(effect, AlbumsEffect::Rebuild)));
    state
}

/// Lay out and report the visible rows, returning the emitted effects.
fn show_all(state: &mut AlbumsState, engine_generation: u64) -> Vec<AlbumsEffect> {
    advance_with(
        state,
        AlbumsEvent::Resized {
            width: 1000.0,
            scale: 1.0,
            narrow: false,
        },
        CoverSource::Engine,
        engine_generation,
    );
    advance_with(
        state,
        AlbumsEvent::VisibleRows(0..100),
        CoverSource::Engine,
        engine_generation,
    )
}

fn fetches(fx: &[AlbumsEffect]) -> Vec<CoverFetch> {
    let mut out = Vec::new();
    for effect in fx {
        if let AlbumsEffect::RequestCovers { requests, .. } = effect {
            out.extend(requests.iter().copied());
        }
    }
    out.sort_by_key(|fetch| (fetch.album, fetch.token));
    out
}

fn decodes(fx: &[AlbumsEffect]) -> Vec<(i64, u64)> {
    fx.iter()
        .filter_map(|effect| match effect {
            AlbumsEffect::Decode(job) => Some((job.id, job.token)),
            _ => None,
        })
        .collect()
}

fn live_fetching(state: &AlbumsState) -> Vec<(i64, i64, u64)> {
    let AlbumsState::Ready(data) = state else {
        panic!("not ready");
    };
    let mut fetching = data.covers.fetching();
    fetching.sort_unstable();
    fetching
}

#[test]
fn engine_admission_requests_cover_files_not_synthetic_decodes() {
    let mut state = ready_engine(ENGINE_GEN);
    let fx = show_all(&mut state, ENGINE_GEN);
    let batch = fetches(&fx);
    assert!(!batch.is_empty(), "visible covers are fetched");
    assert!(
        decodes(&fx).is_empty(),
        "the engine path never submits synthetic decodes"
    );
    // Every request names the album's cover file with a fresh token at this generation.
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    for fetch in &batch {
        let album = data.albums.iter().find(|album| album.id == fetch.album).expect("album");
        assert_eq!(Some(fetch.file), album.cover_file_id);
    }
    let mut tokens: Vec<u64> = batch.iter().map(|fetch| fetch.token).collect();
    tokens.sort_unstable();
    tokens.dedup();
    assert_eq!(tokens.len(), batch.len(), "tokens are unique per attempt");
    for effect in &fx {
        if let AlbumsEffect::RequestCovers { engine_generation, .. } = effect {
            assert_eq!(*engine_generation, ENGINE_GEN);
        }
    }
    // The fetch holds the same decoded reservation a decode would.
    let cost = 144 * 144 * 4;
    assert_eq!(data.covers.reserved, batch.len() * cost);
    assert!(data.covers.reserved <= MAX_COVER_BYTES);
    assert!(data.covers.entries.len() <= MAX_COVER_ENTRIES);
    assert_eq!(live_fetching(&state).len(), batch.len());
}

#[test]
fn cover_thumb_ready_decodes_the_answered_bytes() {
    let mut state = ready_engine(ENGINE_GEN);
    let fx = show_all(&mut state, ENGINE_GEN);
    let batch = fetches(&fx);
    let first = batch[0];
    let jpeg = ente_media::synthetic::jpeg(first.file as u64);
    let fx = advance_with(
        &mut state,
        AlbumsEvent::CoverThumbReady {
            file_id: first.file,
            token: first.token,
            engine_generation: ENGINE_GEN,
            jpeg: jpeg.clone(),
        },
        CoverSource::Engine,
        ENGINE_GEN,
    );
    let jobs = decodes(&fx);
    assert_eq!(jobs.len(), 1, "the answered fetch decodes once");
    assert_eq!(jobs[0].0, first.album);
    assert_eq!(jobs[0].1, first.token);
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    assert!(matches!(
        data.covers.get(&first.album).map(|cover| &cover.state),
        Some(CoverState::Decoding { token, .. }) if *token == first.token
    ));
    // A failed decode still fails the cover closed like the synthetic path.
    let pool_gen = match &state {
        AlbumsState::Ready(data) => data.covers.generation,
        _ => panic!("not ready"),
    };
    let fx = advance_with(
        &mut state,
        AlbumsEvent::CoverDecoded {
            id: first.album,
            generation: pool_gen,
            token: first.token,
            result: Err(ente_media::DecodeError::TooLarge),
        },
        CoverSource::Engine,
        ENGINE_GEN,
    );
    assert!(fx.iter().any(|effect| matches!(effect, AlbumsEffect::Rebuild)));
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    assert!(matches!(
        data.covers.get(&first.album).map(|cover| &cover.state),
        Some(CoverState::Failed)
    ));
}

#[test]
fn stale_fetch_answers_change_nothing() {
    let mut state = ready_engine(ENGINE_GEN);
    let fx = show_all(&mut state, ENGINE_GEN);
    let batch = fetches(&fx);
    let first = batch[0];
    let jpeg = ente_media::synthetic::jpeg(first.file as u64);
    // Wrong token (a re-admission already superseded it).
    let fx = advance_with(
        &mut state,
        AlbumsEvent::CoverThumbReady {
            file_id: first.file,
            token: first.token + 10_000,
            engine_generation: ENGINE_GEN,
            jpeg: jpeg.clone(),
        },
        CoverSource::Engine,
        ENGINE_GEN,
    );
    assert!(fx.is_empty(), "a wrong-token answer changes nothing");
    // Wrong engine generation (fenced while in flight).
    let fx = advance_with(
        &mut state,
        AlbumsEvent::CoverThumbReady {
            file_id: first.file,
            token: first.token,
            engine_generation: ENGINE_GEN + 1,
            jpeg: jpeg.clone(),
        },
        CoverSource::Engine,
        ENGINE_GEN,
    );
    assert!(fx.is_empty(), "a wrong-generation answer changes nothing");
    // Unknown file.
    let fx = advance_with(
        &mut state,
        AlbumsEvent::CoverThumbFailed {
            file_id: 999_999,
            token: first.token,
            engine_generation: ENGINE_GEN,
        },
        CoverSource::Engine,
        ENGINE_GEN,
    );
    assert!(fx.is_empty(), "an unknown file changes nothing");
    // The live attempt survives all three stale answers.
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    assert!(
        matches!(
            data.covers.get(&first.album).map(|cover| &cover.state),
            Some(CoverState::Fetching { token, .. }) if *token == first.token
        ),
        "the live fetch survives stale answers"
    );
}

#[test]
fn cover_thumb_failed_fails_closed_and_reload_retries() {
    let mut state = ready_engine(ENGINE_GEN);
    let fx = show_all(&mut state, ENGINE_GEN);
    let batch = fetches(&fx);
    let first = batch[0];
    let cost = 144 * 144 * 4;
    let reserved_before = match &state {
        AlbumsState::Ready(data) => data.covers.reserved,
        _ => panic!("not ready"),
    };
    let fx = advance_with(
        &mut state,
        AlbumsEvent::CoverThumbFailed {
            file_id: first.file,
            token: first.token,
            engine_generation: ENGINE_GEN,
        },
        CoverSource::Engine,
        ENGINE_GEN,
    );
    assert!(fx.iter().any(|effect| matches!(effect, AlbumsEffect::Rebuild)));
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    assert!(matches!(
        data.covers.get(&first.album).map(|cover| &cover.state),
        Some(CoverState::Failed)
    ));
    assert_eq!(
        data.covers.reserved,
        reserved_before - cost,
        "a failed fetch releases its decoded reservation"
    );
    let reserved_failed = reserved_before - cost;
    // A repeated failure for the terminal attempt stays quiet (drive-to-silence: 1,000
    // repeats must not arm anything — albums owns no timers).
    for _ in 0..1000 {
        let fx = advance_with(
            &mut state,
            AlbumsEvent::CoverThumbFailed {
                file_id: first.file,
                token: first.token,
                engine_generation: ENGINE_GEN,
            },
            CoverSource::Engine,
            ENGINE_GEN,
        );
        assert!(fx.is_empty(), "a repeated failure on the failed attempt stays quiet");
    }
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    assert_eq!(data.covers.reserved, reserved_failed);
    // A reload drops the failure and re-admits with a fresh token.
    advance_with(&mut state, AlbumsEvent::Reload, CoverSource::Engine, ENGINE_GEN);
    let fx = advance_with(
        &mut state,
        AlbumsEvent::AlbumsLoaded {
            attempt: 1,
            albums: fixture::mixed(),
        },
        CoverSource::Engine,
        ENGINE_GEN,
    );
    let batch = fetches(&fx);
    let retry = batch.iter().find(|fetch| fetch.album == first.album).expect("retried");
    assert_ne!(retry.token, first.token, "the retry mints a fresh token");
    // The old token's late answer still matches nothing.
    let fx = advance_with(
        &mut state,
        AlbumsEvent::CoverThumbReady {
            file_id: first.file,
            token: first.token,
            engine_generation: ENGINE_GEN,
            jpeg: ente_media::synthetic::jpeg(first.file as u64),
        },
        CoverSource::Engine,
        ENGINE_GEN,
    );
    assert!(fx.is_empty());
}

#[test]
fn scrolling_away_cancels_the_fetch_and_readmits_with_a_fresh_token() {
    let mut state = ready_engine(ENGINE_GEN);
    let fx = show_all(&mut state, ENGINE_GEN);
    let batch = fetches(&fx);
    let first = batch[0];
    let reserved_before = match &state {
        AlbumsState::Ready(data) => data.covers.reserved,
        _ => panic!("not ready"),
    };
    let fx = advance_with(
        &mut state,
        AlbumsEvent::VisibleRows(100000..100010),
        CoverSource::Engine,
        ENGINE_GEN,
    );
    let cancels: Vec<ente_sync::ThumbRequest> = fx
        .iter()
        .filter_map(|effect| match effect {
            AlbumsEffect::CancelFetches { requests } => Some(requests.clone()),
            _ => None,
        })
        .flatten()
        .collect();
    assert!(
        cancels
            .iter()
            .any(|request| request.id == first.file && request.token == first.token),
        "scrolling away cancels the in-flight fetch by file and token"
    );
    // The retired fetch releases its reservation immediately: no pool answer will come.
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    assert!(matches!(
        data.covers.get(&first.album).map(|cover| &cover.state),
        Some(CoverState::Absent)
    ));
    assert!(data.covers.reserved < reserved_before);
    // Its late answer matches nothing.
    let fx = advance_with(
        &mut state,
        AlbumsEvent::CoverThumbReady {
            file_id: first.file,
            token: first.token,
            engine_generation: ENGINE_GEN,
            jpeg: ente_media::synthetic::jpeg(first.file as u64),
        },
        CoverSource::Engine,
        ENGINE_GEN,
    );
    assert!(fx.is_empty());
    // Scrolling back re-admits with a fresh token at the same generation.
    let fx = advance_with(
        &mut state,
        AlbumsEvent::VisibleRows(0..100),
        CoverSource::Engine,
        ENGINE_GEN,
    );
    let retry = fetches(&fx)
        .into_iter()
        .find(|fetch| fetch.album == first.album)
        .expect("re-admitted");
    assert_ne!(retry.token, first.token);
}

#[test]
fn overload_lists_fail_closed_and_truncation_fails_every_live_fetch() {
    let mut state = ready_engine(ENGINE_GEN);
    let fx = show_all(&mut state, ENGINE_GEN);
    let batch = fetches(&fx);
    assert!(batch.len() > 1);
    let first = batch[0];
    // A complete notice fails exactly the listed attempts.
    let listed: Vec<ente_sync::ThumbRequest> = batch[..1]
        .iter()
        .map(|fetch| ente_sync::ThumbRequest {
            id: fetch.file,
            token: fetch.token,
        })
        .collect();
    let fx = advance_with(
        &mut state,
        AlbumsEvent::CoversOverloaded {
            requests: listed,
            overflowed: false,
            watermark: u64::MAX,
            engine_generation: ENGINE_GEN,
        },
        CoverSource::Engine,
        ENGINE_GEN,
    );
    assert!(fx.iter().any(|effect| matches!(effect, AlbumsEffect::Rebuild)));
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    assert!(matches!(
        data.covers.get(&first.album).map(|cover| &cover.state),
        Some(CoverState::Failed)
    ));
    assert!(
        matches!(
            data.covers.get(&batch[1].album).map(|cover| &cover.state),
            Some(CoverState::Fetching { .. })
        ),
        "unlisted fetches keep running on a complete notice"
    );
    // A truncated notice fails every other live fetch: unlisted attempts may have been
    // dropped without a name, and wedging in `Fetching` would idle-spin nothing but
    // also never paint.
    let fx = advance_with(
        &mut state,
        AlbumsEvent::CoversOverloaded {
            requests: Vec::new(),
            overflowed: true,
            watermark: u64::MAX,
            engine_generation: ENGINE_GEN,
        },
        CoverSource::Engine,
        ENGINE_GEN,
    );
    assert!(fx.iter().any(|effect| matches!(effect, AlbumsEffect::Rebuild)));
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    assert!(
        data.covers.fetching().is_empty(),
        "no fetch stays live after a truncated notice"
    );
    // A repeated truncated notice with nothing live stays quiet.
    let fx = advance_with(
        &mut state,
        AlbumsEvent::CoversOverloaded {
            requests: Vec::new(),
            overflowed: true,
            watermark: u64::MAX,
            engine_generation: ENGINE_GEN,
        },
        CoverSource::Engine,
        ENGINE_GEN,
    );
    assert!(fx.is_empty());
}

#[test]
fn refused_fetch_batch_fails_closed() {
    let mut state = ready_engine(ENGINE_GEN);
    let fx = show_all(&mut state, ENGINE_GEN);
    let batch = fetches(&fx);
    let first = batch[0];
    let fx = advance_with(
        &mut state,
        AlbumsEvent::CoverRequestFailed {
            requests: vec![ente_sync::ThumbRequest {
                id: first.file,
                token: first.token,
            }],
            engine_generation: ENGINE_GEN,
        },
        CoverSource::Engine,
        ENGINE_GEN,
    );
    assert!(fx.iter().any(|effect| matches!(effect, AlbumsEffect::Rebuild)));
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    assert!(matches!(
        data.covers.get(&first.album).map(|cover| &cover.state),
        Some(CoverState::Failed)
    ));
}

#[test]
fn reload_carries_live_fetches_without_cancel_or_rerequest() {
    let mut state = ready_engine(ENGINE_GEN);
    show_all(&mut state, ENGINE_GEN);
    let before = live_fetching(&state);
    assert!(!before.is_empty());
    advance_with(&mut state, AlbumsEvent::Reload, CoverSource::Engine, ENGINE_GEN);
    let fx = advance_with(
        &mut state,
        AlbumsEvent::AlbumsLoaded {
            attempt: 1,
            albums: fixture::mixed(),
        },
        CoverSource::Engine,
        ENGINE_GEN,
    );
    assert!(
        !fx.iter().any(|effect| matches!(
            effect,
            AlbumsEffect::CancelFetches { .. } | AlbumsEffect::CancelCovers { .. }
        )),
        "an identical reload cancels nothing"
    );
    assert!(fetches(&fx).is_empty(), "carried fetches are not re-requested");
    assert_eq!(live_fetching(&state), before, "attempts carry over intact");
}

#[test]
fn reload_with_a_changed_cover_file_cancels_and_refetches() {
    let mut state = ready_engine(ENGINE_GEN);
    show_all(&mut state, ENGINE_GEN);
    let before = live_fetching(&state);
    let (album, file, token) = before[0];
    let changed: Vec<super::machine::AlbumEntry> = fixture::mixed()
        .into_iter()
        .map(|mut entry| {
            if entry.id == album {
                entry.cover_file_id = Some(file + 500_000);
            }
            entry
        })
        .collect();
    advance_with(&mut state, AlbumsEvent::Reload, CoverSource::Engine, ENGINE_GEN);
    let fx = advance_with(
        &mut state,
        AlbumsEvent::AlbumsLoaded {
            attempt: 1,
            albums: changed,
        },
        CoverSource::Engine,
        ENGINE_GEN,
    );
    let cancels: Vec<ente_sync::ThumbRequest> = fx
        .iter()
        .filter_map(|effect| match effect {
            AlbumsEffect::CancelFetches { requests } => Some(requests.clone()),
            _ => None,
        })
        .flatten()
        .collect();
    assert_eq!(cancels.len(), 1);
    assert_eq!(cancels[0].id, file);
    assert_eq!(cancels[0].token, token);
    let retry = fetches(&fx)
        .into_iter()
        .find(|fetch| fetch.album == album)
        .expect("refetched");
    assert_eq!(retry.file, file + 500_000);
    assert_ne!(retry.token, token);
    // The dropped fetch's late answer matches nothing.
    let fx = advance_with(
        &mut state,
        AlbumsEvent::CoverThumbReady {
            file_id: file,
            token,
            engine_generation: ENGINE_GEN,
            jpeg: ente_media::synthetic::jpeg(file as u64),
        },
        CoverSource::Engine,
        ENGINE_GEN,
    );
    assert!(fx.is_empty());
}

#[test]
fn truncated_notice_spares_fetches_minted_after_its_watermark() {
    // A truncated notice is generated for one rejected batch (watermark = its newest
    // token) but delivered later; fetches minted after it were never rejected, and the
    // scheduler may already have accepted them. Only attempts at or below the watermark
    // may have been dropped unlisted, so only those fail.
    let mut state = ready_engine(ENGINE_GEN);
    let fx = show_all(&mut state, ENGINE_GEN);
    let batch = fetches(&fx);
    assert!(batch.len() > 1);
    let (first, last) = (batch[0], batch[batch.len() - 1]);
    assert!(first.token < last.token);
    let fx = advance_with(
        &mut state,
        AlbumsEvent::CoversOverloaded {
            requests: Vec::new(),
            overflowed: true,
            watermark: first.token,
            engine_generation: ENGINE_GEN,
        },
        CoverSource::Engine,
        ENGINE_GEN,
    );
    assert!(fx.iter().any(|effect| matches!(effect, AlbumsEffect::Rebuild)));
    let AlbumsState::Ready(data) = &state else {
        panic!("not ready");
    };
    assert!(
        matches!(
            data.covers.get(&first.album).map(|cover| &cover.state),
            Some(CoverState::Failed)
        ),
        "an attempt at the watermark may have been dropped unlisted"
    );
    assert!(
        matches!(
            data.covers.get(&last.album).map(|cover| &cover.state),
            Some(CoverState::Fetching { .. })
        ),
        "a fetch minted after the notice was never rejected and keeps its attempt"
    );
}
