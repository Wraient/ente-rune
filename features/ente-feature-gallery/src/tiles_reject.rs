//! Engine overload and reject batches: charged or deferred backoff for the matching attempts.

use super::*;

impl Tiles {
    pub(super) fn overloaded(
        &mut self,
        generation: u64,
        requests: &[TileToken],
        overflowed: bool,
        watermark: u64,
        now: f64,
    ) {
        if overflowed {
            // The notice list was truncated at 256: charge the explicitly named rejections,
            // and defer every other covered attempt without consuming retry budget. Coverage
            // is by token: an attempt newer than the notice (`token > watermark`, minted by
            // a re-admission after the notice) may hold a healthy in-flight fetch and must
            // not be deferred for someone else's overload — the same rule as pool `Full`.
            self.reject(generation, requests, true, true, now);
            for (id, tile) in &mut self.entries {
                if let TileState::Requested {
                    generation: g,
                    token: t,
                    attempt,
                    bytes,
                } = &tile.state
                    && (*g == generation && *t <= watermark)
                    && !requests.iter().any(|r| r.id == *id && r.token == *t)
                {
                    self.reserved -= bytes;
                    tile.state = backoff_defer(*attempt, now);
                }
            }
        } else {
            self.reject(generation, requests, true, true, now);
        }
    }

    pub(super) fn reject(
        &mut self,
        generation: u64,
        requests: &[TileToken],
        requested: bool,
        count_attempt: bool,
        now: f64,
    ) {
        let next_state = |attempt| {
            if count_attempt {
                backoff_or_fail(attempt, now)
            } else {
                backoff_defer(attempt, now)
            }
        };
        for req in requests {
            let Some(tile) = self.entries.get_mut(&req.id) else {
                continue;
            };
            let next = match &tile.state {
                TileState::Requested {
                    generation: g,
                    token: t,
                    attempt,
                    bytes,
                } if requested && *g == generation && *t == req.token => Some((*attempt, *bytes, 0)),
                TileState::Decoding {
                    generation: g,
                    token: t,
                    attempt,
                    bytes,
                    source,
                    ..
                } if !requested && *g == generation && *t == req.token => {
                    Some((*attempt, *bytes, source.encoded_bytes()))
                }
                TileState::Requested { .. }
                | TileState::DecodeHeld { .. }
                | TileState::Decoding { .. }
                | TileState::Deferred { .. }
                | TileState::Backoff { .. }
                | TileState::Ready { .. }
                | TileState::Failed => None,
            };
            if let Some((attempt, bytes, encoded)) = next {
                self.reserved -= bytes;
                self.retained_encoded -= encoded;
                tile.state = next_state(attempt);
            }
        }
    }
}
