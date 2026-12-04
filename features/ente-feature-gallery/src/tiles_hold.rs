//! Held payloads after decode-pool backpressure (issue #17).
//!
//! `DecodeFull` keeps the fetched encoded bytes in `TileState::DecodeHeld` instead of dropping
//! them and going `Backoff`; `Decoded` answers retry held jobs with their original attempt
//! token. Token-scoped `Dropped` outcomes retire exactly the attempt that ended without an
//! answer. No path here requests the engine again.

use super::*;
use ente_media::DropReason;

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

impl Tiles {
    /// An accepted decode job ended without an answer. A matching live attempt is retired:
    /// any reason releases its payload and reservation and leaves the tile `Deferred` for an
    /// uncharged re-fetch, so it can never stay `Decoding` after the executor forgot it. A
    /// `Budget` drop is bounded: after [`MAX_BUDGET_DROPS`] drops for the same mounted item
    /// the tile becomes `Failed` instead of refetching forever; a successful decode resets
    /// the count. A stale or superseded token changes no tile. Every dropped
    /// outcome frees a decode slot, so one held payload is retried afterwards.
    pub(super) fn dropped(
        &mut self,
        id: i64,
        generation: u64,
        token: u64,
        reason: DropReason,
        fx: &mut Vec<TileEffect>,
    ) {
        if let Some(tile) = self.entries.get_mut(&id) {
            let retired = match &tile.state {
                TileState::Decoding {
                    generation: g,
                    token: t,
                    attempt,
                    bytes,
                    source,
                } if *g == generation && *t == token => Some((*attempt, *bytes, source.encoded_bytes())),
                TileState::Requested { .. }
                | TileState::DecodeHeld { .. }
                | TileState::Decoding { .. }
                | TileState::Deferred { .. }
                | TileState::Backoff { .. }
                | TileState::Ready { .. }
                | TileState::Failed => None,
            };
            if let Some((attempt, bytes, encoded)) = retired {
                self.reserved -= bytes;
                self.retained_encoded -= encoded;
                if reason == DropReason::Budget {
                    tile.budget_drops = tile.budget_drops.saturating_add(1);
                    if tile.budget_drops >= MAX_BUDGET_DROPS {
                        tile.state = TileState::Failed;
                    } else {
                        tile.state = TileState::Deferred { attempt };
                    }
                } else {
                    tile.state = TileState::Deferred { attempt };
                }
            }
        }
        self.retry_held(1, fx);
    }
}
