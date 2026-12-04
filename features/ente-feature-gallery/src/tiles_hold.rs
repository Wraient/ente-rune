//! Held payloads after decode-pool backpressure (issue #17).
//!
//! `DecodeFull` keeps the fetched encoded bytes in `TileState::DecodeHeld` instead of dropping
//! them and going `Backoff`; capacity events (`Decoded` answers and `DecodeCapacity`) retry the
//! held job with its original attempt token. No path here requests the engine again.

use super::*;

impl Tiles {
    /// Pool backpressure: keep the fetched payload (already counted in the retained encoded
    /// budget since its `ThumbReady`) and retry it when capacity frees, without another engine
    /// fetch and without spending an attempt.
    pub(super) fn decode_full(&mut self, generation: u64, requests: &[TileToken]) {
        for req in requests {
            let Some(tile) = self.entries.get_mut(&req.id) else {
                continue;
            };
            let held = match &tile.state {
                TileState::Decoding {
                    generation: g,
                    token: t,
                    attempt,
                    bytes,
                    source,
                } if *g == generation && *t == req.token => Some((*attempt, *bytes, source.clone())),
                TileState::Requested { .. }
                | TileState::DecodeHeld { .. }
                | TileState::Decoding { .. }
                | TileState::Deferred { .. }
                | TileState::Backoff { .. }
                | TileState::Ready { .. }
                | TileState::Failed => None,
            };
            let Some((attempt, bytes, source)) = held else {
                continue;
            };
            // The payload already counts against the tile-retained budget from `ThumbReady`;
            // holding it moves no bytes and must not re-check the cap.
            tile.state = TileState::DecodeHeld {
                generation,
                token: req.token,
                attempt,
                bytes,
                source,
            };
        }
    }

    /// Retries up to `slots` held payloads in window order (visible first), turning each into
    /// a new decode submit with the same attempt token. A submit that is still `Full` comes
    /// back as `DecodeFull` and returns the tile to `DecodeHeld` with its bytes intact; it
    /// never re-requests the engine and never spends an attempt.
    pub(super) fn retry_held(&mut self, slots: usize, fx: &mut Vec<TileEffect>) {
        let mut retried = 0usize;
        for index in 0..self.window.len() {
            if retried >= slots {
                break;
            }
            let id = self.window[index];
            let Some(tile) = self.entries.get_mut(&id) else {
                continue;
            };
            let held = match &tile.state {
                TileState::DecodeHeld {
                    generation,
                    token,
                    attempt,
                    bytes,
                    source,
                } => Some((*generation, *token, *attempt, *bytes, source.clone())),
                TileState::Requested { .. }
                | TileState::Decoding { .. }
                | TileState::Deferred { .. }
                | TileState::Backoff { .. }
                | TileState::Ready { .. }
                | TileState::Failed => None,
            };
            let Some((generation, token, attempt, bytes, source)) = held else {
                continue;
            };
            tile.state = TileState::Decoding {
                generation,
                token,
                attempt,
                bytes,
                source: source.clone(),
            };
            fx.push(TileEffect::Decode(Job {
                id,
                generation,
                token,
                target_px: self.target_px.max(1),
                source,
            }));
            retried += 1;
        }
    }
}
