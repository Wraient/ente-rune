//! Admission pins added after local review: one cancel per scrolled-away attempt, empty
//! reversed visible ranges, and a byte cap that follows the visible demand.
#![forbid(unsafe_code)]

use super::cover_tests::decodes;
use super::machine::*;
use super::machine_tests::ready_mixed;
use crate::covers::MAX_COVER_BYTES;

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
        visible: None,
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
