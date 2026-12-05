//! Truncated overload notices: coverage is by attempt token (issue #41 follow-up).

use super::*;

fn token_of(tiles: &Tiles, id: i64) -> u64 {
    token_of_opt(tiles, id).unwrap_or_else(|| panic!("tile {id} has no in-flight token"))
}

fn token_of_opt(tiles: &Tiles, id: i64) -> Option<u64> {
    match tiles.get(&id).map(|t| t.state.clone()) {
        Some(TileState::Requested { token, .. } | TileState::Decoding { token, .. }) => Some(token),
        _ => None,
    }
}

#[test]
fn stale_truncated_overload_does_not_defer_the_replacement_attempt() {
    // A stale truncated notice names only the old token; the replacement postdates the
    // covered range, so it must stay Requested instead of deferring the old batch.
    let mut tiles = Tiles::new(Source::Engine);
    tiles.step(
        0.0,
        TileEvent::Viewport {
            visible: vec![7],
            ring: Vec::new(),
            target_px: 64,
        },
    );
    let old_token = token_of(&tiles, 7);
    tiles.step(
        1.0,
        TileEvent::Viewport {
            visible: vec![8],
            ring: Vec::new(),
            target_px: 64,
        },
    );
    tiles.step(
        2.0,
        TileEvent::Viewport {
            visible: vec![7],
            ring: Vec::new(),
            target_px: 64,
        },
    );
    let new_token = token_of(&tiles, 7);
    assert_ne!(old_token, new_token, "re-admission must mint a fresh token");
    let fx = tiles.step(
        3.0,
        TileEvent::Overloaded {
            generation: 0,
            requests: vec![TileToken {
                id: 7,
                token: old_token,
            }],
            overflowed: true,
            watermark: old_token,
        },
    );
    assert!(
        matches!(tiles.get(&7).map(|t| t.state.clone()), Some(TileState::Requested { token, .. }) if token == new_token),
        "a stale truncated notice must not defer the replacement attempt: {:?}",
        tiles.get(&7).map(|t| t.state.clone())
    );
    assert!(fx.is_empty(), "a stale notice must defer nothing: {fx:?}");
    // A thousand more stale notices stay quiet instead of marching it toward Failed.
    for _ in 0..1000 {
        let again = tiles.step(
            3.0,
            TileEvent::Overloaded {
                generation: 0,
                requests: vec![TileToken {
                    id: 7,
                    token: old_token,
                }],
                overflowed: true,
                watermark: old_token,
            },
        );
        assert!(
            matches!(tiles.get(&7).map(|t| t.state.clone()), Some(TileState::Requested { token, .. }) if token == new_token)
        );
        assert!(again.is_empty(), "a stale notice must emit nothing: {again:?}");
    }
    assert!(tiles.next_wake().is_none());
    let fx = tiles.step(
        4.0,
        TileEvent::ThumbReady {
            id: 7,
            generation: 0,
            token: new_token,
            jpeg: vec![1],
        },
    );
    assert!(
        fx.iter()
            .any(|e| matches!(e, TileEffect::Decode(job) if job.id == 7 && job.token == new_token)),
        "the replacement's healthy fetch must still decode: {fx:?}"
    );
}
