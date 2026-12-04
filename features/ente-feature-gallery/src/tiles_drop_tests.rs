//! Token-scoped dropped outcomes for the thumbnail machine: retire the exact attempt,
//! release its bytes/reservation, and ignore stale or superseded tokens.

use super::*;
use ente_media::DropReason;

fn token_of(tiles: &Tiles, id: i64) -> u64 {
    match tiles.get(&id).map(|t| &t.state) {
        Some(
            TileState::Requested { token, .. }
            | TileState::DecodeHeld { token, .. }
            | TileState::Decoding { token, .. },
        ) => *token,
        other => panic!("tile {id} has no in-flight token: {other:?}"),
    }
}

fn ready(tiles: &mut Tiles, id: i64, payload: Vec<u8>) {
    tiles.step(
        0.0,
        TileEvent::ThumbReady {
            id,
            generation: tiles.generation(),
            token: token_of(tiles, id),
            jpeg: payload,
        },
    );
}

fn request_tokens(fx: &[TileEffect]) -> Vec<TileToken> {
    fx.iter()
        .flat_map(|effect| match effect {
            TileEffect::RequestThumbnails { requests, .. } => requests.clone(),
            _ => Vec::new(),
        })
        .collect()
}

fn rgba64() -> Rgba {
    Rgba {
        width: 64,
        height: 64,
        pixels: vec![0; 64 * 64 * 4],
    }
}

#[test]
fn a_dropped_current_attempt_releases_bytes_and_recovers() {
    let mut tiles = Tiles::new(Source::Engine);
    tiles.step(
        0.0,
        TileEvent::Viewport {
            visible: vec![1],
            ring: Vec::new(),
            target_px: 64,
        },
    );
    let token = token_of(&tiles, 1);
    ready(&mut tiles, 1, vec![0; 96]);
    assert!(matches!(
        tiles.get(&1).map(|t| &t.state),
        Some(TileState::Decoding { token: t, .. }) if *t == token
    ));
    assert_eq!(tiles.retained_encoded_bytes(), 96);

    let fx = tiles.step(
        0.0,
        TileEvent::Dropped {
            id: 1,
            generation: 0,
            token,
            reason: DropReason::Budget,
        },
    );
    assert!(
        matches!(
            tiles.get(&1).map(|t| &t.state),
            Some(TileState::Deferred { attempt: 0 } | TileState::Requested { token: 1, .. })
        ),
        "a matching drop retires the exact attempt before admission: {:?}",
        tiles.get(&1).map(|t| &t.state)
    );
    assert_eq!(tiles.retained_encoded_bytes(), 0, "its encoded bytes are released");
    assert_eq!(
        tiles.reserved(),
        64 * 64 * 4,
        "the retried attempt reserves only its fresh pixel cost"
    );
    let refetch = request_tokens(&fx)
        .into_iter()
        .find(|request| request.id == 1)
        .expect("admission refetches the deferred tile without a timer");
    assert!(tiles.next_wake().is_none());

    tiles.step(
        0.0,
        TileEvent::ThumbReady {
            id: 1,
            generation: 0,
            token: refetch.token,
            jpeg: vec![0; 96],
        },
    );
    tiles.step(
        0.0,
        TileEvent::Decoded {
            id: 1,
            generation: 0,
            token: refetch.token,
            result: Ok(rgba64()),
        },
    );
    assert!(matches!(tiles.get(&1).map(|t| &t.state), Some(TileState::Ready { .. })));
    assert_eq!(tiles.pending(), 0);
    assert_eq!(tiles.retained_encoded_bytes(), 0);
    assert!(tiles.next_wake().is_none());
}

#[test]
fn a_dropped_cancelled_or_superseded_token_changes_nothing() {
    let mut tiles = Tiles::new(Source::Engine);
    tiles.step(
        0.0,
        TileEvent::Viewport {
            visible: vec![1],
            ring: Vec::new(),
            target_px: 64,
        },
    );
    let token = token_of(&tiles, 1);
    ready(&mut tiles, 1, vec![0; 64]);
    let before = tiles.get(&1).map(|t| t.state.clone());
    let fx = tiles.step(
        0.0,
        TileEvent::Dropped {
            id: 1,
            generation: 0,
            token: token.wrapping_add(1),
            reason: DropReason::Budget,
        },
    );
    assert!(fx.is_empty(), "a stale dropped token has no effect: {fx:?}");
    assert_eq!(tiles.get(&1).map(|t| t.state.clone()), before);
    assert_eq!(tiles.retained_encoded_bytes(), 64);

    tiles.step(0.0, TileEvent::Clear);
    assert!(
        tiles
            .step(
                0.0,
                TileEvent::Dropped {
                    id: 1,
                    generation: 0,
                    token,
                    reason: DropReason::Cancelled,
                },
            )
            .is_empty(),
        "a superseded token after Clear finds no tile"
    );
    assert!(tiles.is_empty());
}
