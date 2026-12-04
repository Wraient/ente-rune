//! The tiles state machine's external protocol: per-attempt identity plus the events it
//! answers and the effects it emits (`machine.rs` maps these to gallery events/effects).
//!
//! Every engine fetch and every decode job carries a per-attempt token minted when its tile
//! is (re)admitted. Answers (`ThumbReady`, `ThumbFailed`, `Decoded`, overload/reject batches)
//! and cancels are keyed by `(id, token)`, so a drop → re-admit at the same generation can
//! never mistake the old request's answer for the new one: a stale token's answer is a no-op
//! in the tile machine (no `Backoff`, no `Failed`, no `Decode`).

use ente_media::{DecodeError, Job, Rgba};
use rune::Pixels;

/// One admitted thumbnail attempt: the tile plus the per-attempt token its admission minted.
/// This is the engine's [`ente_sync::ThumbRequest`]: a tile dropped and re-admitted mints a
/// fresh token, so the two attempts never share an identity even though they share
/// `(id, generation)`. Answers and cancels carry it end to end (engine command → tile
/// machine → decode job), so a stale token's answer is always a no-op for the new attempt.
pub use ente_sync::ThumbRequest as TileToken;

#[derive(Debug)]
pub enum TileEvent {
    Viewport {
        visible: Vec<i64>,
        ring: Vec<i64>,
        target_px: u32,
    },
    Rest,
    Wake,
    ThumbReady {
        id: i64,
        generation: u64,
        token: u64,
        jpeg: Vec<u8>,
    },
    ThumbFailed {
        id: i64,
        generation: u64,
        token: u64,
    },
    Decoded {
        id: i64,
        generation: u64,
        token: u64,
        result: Result<Rgba, DecodeError>,
    },
    Overloaded {
        generation: u64,
        requests: Vec<TileToken>,
        overflowed: bool,
        /// Highest attempt token this notice covers. A truncated notice defers an unlisted
        /// current-generation `Requested` attempt only when its token is within range
        /// (`token <= watermark`); a re-admission minted after the notice carries a larger
        /// token and is left alone, so a stale notice can never defer its replacement.
        watermark: u64,
    },
    RequestFailed {
        generation: u64,
        requests: Vec<TileToken>,
    },
    DecodeRejected {
        generation: u64,
        requests: Vec<TileToken>,
    },
    /// Pool backpressure (`SubmitError::Full`): back off without counting as a tile failure.
    DecodeFull {
        generation: u64,
        requests: Vec<TileToken>,
    },
    /// An accepted decode job that ended without a `Decoded` answer, carrying its exact
    /// attempt identity. A matching `Decoding` tile releases its payload and reservation and
    /// becomes `Deferred` (an uncharged refetch); a stale or superseded token changes no tile.
    /// The outcome always frees a decode slot, so one held payload may be retried after it.
    Dropped {
        id: i64,
        generation: u64,
        token: u64,
        reason: ente_media::DropReason,
    },
    Retain {
        present: std::collections::HashSet<i64>,
        clear_failed: bool,
    },
    TimelineViewport {
        visible: Vec<i64>,
        ring: Vec<i64>,
        target_px: u32,
        clear_failed: bool,
    },
    Clear,
}

#[derive(Debug)]
pub enum TileEffect {
    RequestThumbnails {
        requests: Vec<TileToken>,
        generation: u64,
    },
    /// Drop in-flight engine fetches for these attempts only; retained tiles keep theirs
    /// (issue #18). `generation` only rejects stale commands, never aborts by itself.
    /// Attempts are keyed by token, so a cancel that hits a full command queue and is
    /// dropped is only wasted bandwidth: the re-admission's new token supersedes the orphan
    /// at the engine, and the orphan's late answer matches no current attempt.
    CancelThumbnails {
        requests: Vec<TileToken>,
        generation: u64,
    },
    /// Drop queued/undelivered pool decodes for these attempts without a generation bump.
    /// Attempts are keyed by token, so an older admission's cancel can never discard or
    /// deliver a newer admission's decode.
    CancelDecodes {
        requests: Vec<TileToken>,
    },
    Decode(Job),
    DecodeGeneration(u64),
    Paint {
        pixels: Pixels,
        image: Rgba,
    },
    WakeAt(f64),
    Rebuild,
}
