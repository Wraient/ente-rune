//! Per-file full-size fetch/decode/retry state machine and cache budget constants.
//!
//! Each entry in the open viewer's slot list covers one file in the directional
//! prefetch window `[behind, current, ahead, ahead + 1]`. Absence from the list
//! has one meaning: not yet requested in this window.
//!
//! Cancellation is silent: navigation retires the attempt, so a late answer matches
//! no live attempt and changes nothing. In-window preemption preserves the retry
//! count in an immediately due Backoff; leaving the window removes the slot. Only answers that carry the slot's live `attempt` are
//! honoured; anything else is stale. A cancelled fetch is never reported back (the
//! engine has no per-file failure event for superseded full downloads), so cancel
//! consumes no retry and marks nothing failed.

use std::path::PathBuf;

use ente_media::Rgba;
use rune::Pixels;

use crate::{ExifSummary, ViewerItem, ViewerProgress};

/// Decoded full-size cache budget (`144 MiB`): the current slide plus up to three
/// prefetched neighbours under the directional window. PLAN D6 budgets gallery
/// thumbnails at 48 MiB active; the viewer holds full pixels instead, so its budget is
/// stated separately here and in `docs/design/viewer.md`.
pub const VIEWER_CACHE_BYTES: usize = 144 * 1024 * 1024;

/// Maximum decoded pixel buffer per full-size image (`~32 MP` RGBA8). Images larger
/// than the issued `DecodeFull.max_bytes` are refused with [`DecodeFailure::TooLarge`],
/// never downscaled: a neighbour refused under its reduced cap fails `CapLimited`
/// and retries at this full cap when selected; only a refusal issued at this cap
/// is terminal.
pub const MAX_SINGLE_IMAGE_BYTES: usize = 128 * 1024 * 1024;

/// Maximum cached/active full-size slots (`[behind, current, ahead, ahead + 1]`;
/// PhotoSwipe's directional, slide-counted `preload: [1, 2]`).
pub const MAX_SLOTS: usize = 4;

/// Maximum fetch/decode failures per file before [`SlotState::Failed`]. Every
/// failure counts, including decoder saturation (`Rejected`): a retry-free
/// failure input would re-fetch and rebuild forever without ever failing.
pub const MAX_ATTEMPTS: u8 = 5;

const BACKOFF_BASE_SECS: f64 = 0.050;
const BACKOFF_CAP_SECS: f64 = 2.0;

/// Full-file download progress (`download-progress.ts:4-16`: preparing, downloading
/// with an optional total, decrypting once `loaded >= total`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DownloadProgress {
    Preparing,
    Downloading { loaded: u64, total: Option<u64> },
    Decrypting,
}

/// Why a file stopped retrying. [`FailureDisposition::Retryable`] and
/// [`FailureDisposition::CapLimited`] answer [`crate::ViewerEvent::Retry`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureDisposition {
    /// Transient network/decrypt/decode failure, retries exhausted; manual retry allowed.
    Retryable,
    /// Refused under a reduced neighbour decode cap, not the full per-image one:
    /// selecting the slide re-admits it at the full cap, and manual retry answers.
    CapLimited,
    /// Deleted/unavailable file or undecodable bytes; manual retry is ignored.
    Permanent,
}

/// How one fetch attempt ended. There is no cancelled variant: our own navigation
/// removes the slot first, so a cancelled fetch has nobody left to answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FetchFailure {
    /// Transient network, server, or queue-full failure; retries up to [`MAX_ATTEMPTS`].
    Transient(String),
    /// File no longer visible, deleted, or missing its key envelope.
    Permanent(String),
}

/// How one decode attempt ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DecodeFailure {
    /// Decoder unavailable, saturated, or submission rejected; counts toward
    /// [`MAX_ATTEMPTS`]. The runner waits for its decode permit under the
    /// attempt's absolute deadline and reports expiry here, never as a
    /// retry-free input (see `docs/design/viewer.md`).
    Rejected(String),
    /// Corrupt/unsupported image bytes.
    Malformed(String),
    /// Exceeds the issued `DecodeFull.max_bytes` (the full per-image cap for the
    /// current slide, the remaining budget for a neighbour).
    TooLarge,
}

/// Where the bytes to decode come from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FullSource {
    Path(PathBuf),
    Synthetic { seed: u64 },
}

/// A successfully decoded full-size image with its EXIF summary.
#[derive(Debug)]
pub struct DecodedImage {
    pub rgba: Rgba,
    pub exif: Option<ExifSummary>,
}

/// How a fetch/decode attempt got its decode cap. Carried from admission
/// through fetch, decode, and backoff, so a retry re-issues the same cap class
/// instead of dropping a promoted full-cap attempt back to the estimate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CapSource {
    /// Issued the file's estimated bytes (or the reduced neighbour remainder):
    /// a `TooLarge` refusal retries at the full cap via `CapLimited`.
    Estimate,
    /// Issued the full per-image cap as the retry of a `CapLimited` refusal,
    /// keeping the refused attempt's consumed retries: a `TooLarge` refusal is
    /// terminal.
    Promoted,
    /// Issued the full per-image cap because the estimate already is the cap
    /// (unknown or huge dimensions): a `TooLarge` refusal is terminal.
    Full,
}

impl CapSource {
    /// Fresh-admission intent for an estimated size: the full cap only when
    /// the estimate already reaches it.
    pub(crate) fn for_estimate(estimate: usize) -> Self {
        if estimate >= MAX_SINGLE_IMAGE_BYTES {
            Self::Full
        } else {
            Self::Estimate
        }
    }
}

/// One file's load state. `reserved_bytes` is held from admission until the slot leaves
/// `Fetching`/`Decoding`/`Ready`, so the window budget is enforced at admission.
#[derive(Clone, Debug, PartialEq)]
pub enum SlotState {
    Fetching {
        attempt: u64,
        retries: u8,
        reserved_bytes: usize,
        progress: DownloadProgress,
        /// Admitted cap class: the decode issues the full per-image cap for
        /// `Promoted`/`Full` and the estimate for `Estimate`.
        cap: CapSource,
    },
    Decoding {
        attempt: u64,
        retries: u8,
        reserved_bytes: usize,
        /// Cap class of the issued `DecodeFull.max_bytes`: `Estimate` refuses
        /// `TooLarge` as retryable `CapLimited`, `Promoted`/`Full` as terminal.
        /// Set at admission (the fixture path) or patched by
        /// `reconcile::handle_slot_event`, which owns the cap — never guessed
        /// here. Before that patch it carries the fetch's admission intent; the
        /// patch overwrites it with the issued class.
        cap: CapSource,
    },
    Backoff {
        retries: u8,
        due: f64,
        last_error: String,
        /// Cap class of the failed attempt, so re-admission re-issues a
        /// promoted full-cap attempt instead of dropping it to the estimate.
        cap: CapSource,
    },
    Ready {
        width: u32,
        height: u32,
        bytes: usize,
        exif: Option<ExifSummary>,
    },
    /// Neighbour previously decoded to `known_bytes`, which exceeds the remaining budget
    /// right now; holds `0` pixel bytes and suppresses re-fetch ping-pong until budget
    /// frees or it becomes current.
    BudgetSkipped { known_bytes: usize },
    Failed {
        message: String,
        disposition: FailureDisposition,
        /// Attempts consumed, including the failing one: a refused estimate
        /// (`CapLimited`) resumes its promotion from here instead of restarting
        /// at zero, which would loop a stale estimate plus saturation forever.
        retries: u8,
    },
}

impl SlotState {
    pub fn reserved_bytes(&self) -> usize {
        match self {
            Self::Fetching { reserved_bytes, .. } | Self::Decoding { reserved_bytes, .. } => *reserved_bytes,
            Self::Ready { bytes, .. } => *bytes,
            Self::Backoff { .. } | Self::BudgetSkipped { .. } | Self::Failed { .. } => 0,
        }
    }

    pub fn is_in_flight(&self) -> bool {
        matches!(self, Self::Fetching { .. } | Self::Decoding { .. })
    }
}

/// One window entry: the file, its pixel handle, and its load state.
#[derive(Debug)]
pub struct SlotEntry {
    pub file_id: i64,
    pub pixels: Pixels,
    pub state: SlotState,
}

pub(crate) enum SlotEvent {
    FetchProgress {
        attempt: u64,
        progress: DownloadProgress,
    },
    FetchReady {
        attempt: u64,
        source: FullSource,
    },
    FetchFailed {
        attempt: u64,
        failure: FetchFailure,
    },
    Decoded {
        attempt: u64,
        result: Result<DecodedImage, DecodeFailure>,
    },
    Retry,
}

pub(crate) enum SlotStep {
    NoChange,
    Rebuild,
    StartDecode {
        attempt: u64,
        source: FullSource,
    },
    /// A budget-affecting transition (bytes reserved or released): the caller
    /// re-runs admission. Totals are computed from the slots, so no delta rides
    /// along — the state already changed.
    BudgetDelta {
        rebuild: bool,
    },
    DecodedReady {
        image: Rgba,
    },
    ResetToAbsent,
}

/// Decoded-size estimate for the decode cap: exact `w x h x 4` when dims are known,
/// the full per-image cap when they are not (`ente_store::File` carries dims only
/// when sync filled them, and the gallery item the engine hands the viewer carries
/// none at all). This sizes `DecodeFull.max_bytes` only — never admission
/// reservation (see [`admission_bytes`]): the decoder refuses larger images from
/// the headers before they allocate, and
/// [`CapSource::Full`] makes that refusal terminal only at the true cap.
pub(crate) fn estimate_bytes(item: &ViewerItem) -> usize {
    if let (Some(w), Some(h)) = (item.width, item.height)
        && w > 0
        && h > 0
    {
        return (w as usize)
            .saturating_mul(h as usize)
            .saturating_mul(4)
            .clamp(1, MAX_SINGLE_IMAGE_BYTES);
    }
    MAX_SINGLE_IMAGE_BYTES
}

/// Whether the item carries usable source dimensions.
pub(crate) fn dims_known(item: &ViewerItem) -> bool {
    matches!((item.width, item.height), (Some(w), Some(h)) if w > 0 && h > 0)
}

/// Bytes reserved at fetch admission for the window budget: the estimate when
/// dims are known, `0` when they are not. Reserving the 128 MiB worst case for
/// every unknown-dimension neighbour left 16 MiB of headroom beside any
/// current slide, so prefetch never fired; the bound instead lands at decode
/// (remaining-budget cap, header refusal before allocating) and at
/// `settle_ready` on measured bytes. The 144 MiB budget is unchanged
/// (`docs/design/viewer.md`, memory budget and PhotoSwipe prefetch).
pub(crate) fn admission_bytes(item: &ViewerItem) -> usize {
    if dims_known(item) { estimate_bytes(item) } else { 0 }
}

pub(crate) fn backoff_delay(retries: u8) -> f64 {
    (BACKOFF_BASE_SECS * f64::from(1u32 << retries.min(10))).min(BACKOFF_CAP_SECS)
}

/// Progress mapping for `download-progress.ts:4-16`: `loaded >= total` (positive)
/// means the bytes are complete and decryption runs; zero bytes with a known total
/// still shows preparing, and an unknown total stays indeterminate until bytes arrive.
pub(crate) fn progress_view(progress: DownloadProgress) -> ViewerProgress {
    match progress {
        DownloadProgress::Preparing => ViewerProgress::Preparing,
        DownloadProgress::Decrypting => ViewerProgress::Decrypting,
        DownloadProgress::Downloading { loaded, total } => match total {
            Some(total) if total > 0 && loaded >= total => ViewerProgress::Decrypting,
            Some(total) if total > 0 && loaded > 0 => ViewerProgress::Downloading {
                loaded,
                total: Some(total),
                percentage: Some((loaded.saturating_mul(100) / total).min(99) as u8),
            },
            None if loaded > 0 => ViewerProgress::Downloading {
                loaded,
                total: None,
                percentage: None,
            },
            // Zero bytes, or a zero/unknown total with no bytes yet: still preparing.
            _ => ViewerProgress::Preparing,
        },
    }
}

fn backoff_or_fail(retries: u8, now: f64, message: String, cap: CapSource) -> SlotState {
    // The failure in hand counts: the 5th attempt (retries == 4) fails terminally.
    if retries + 1 >= MAX_ATTEMPTS {
        return SlotState::Failed {
            message,
            disposition: FailureDisposition::Retryable,
            retries: retries + 1,
        };
    }
    SlotState::Backoff {
        retries: retries + 1,
        due: now + backoff_delay(retries),
        last_error: message,
        cap,
    }
}

/// One file's transition. Every arm names the exact state x event pair; stale attempts
/// (older or from a removed window) fall into `NoChange` and release nothing.
#[deny(clippy::wildcard_enum_match_arm)]
pub(crate) fn step_slot(entry: &mut SlotEntry, now: f64, next_attempt: &mut u64, event: SlotEvent) -> SlotStep {
    match (&mut entry.state, event) {
        (
            SlotState::Fetching {
                attempt,
                progress: current,
                ..
            },
            SlotEvent::FetchProgress {
                attempt: ev_attempt,
                progress,
            },
        ) => {
            if *attempt != ev_attempt {
                return SlotStep::NoChange;
            }
            // Redraw only when the visible progress changes: the stored raw
            // bytes still update, so a later comparison sees the latest truth.
            let before = progress_view(*current);
            *current = progress;
            if before == progress_view(progress) {
                SlotStep::NoChange
            } else {
                SlotStep::Rebuild
            }
        }
        (
            SlotState::Fetching {
                attempt,
                retries,
                reserved_bytes,
                cap,
                ..
            },
            SlotEvent::FetchReady {
                attempt: ev_attempt,
                source,
            },
        ) => {
            if *attempt != ev_attempt {
                return SlotStep::NoChange;
            }
            let decode_attempt = *next_attempt;
            *next_attempt += 1;
            entry.state = SlotState::Decoding {
                attempt: decode_attempt,
                retries: *retries,
                reserved_bytes: *reserved_bytes,
                // The fetch's admission intent rides along; `handle_slot_event`
                // overwrites it with the issued class once it owns the cap.
                // `Estimate` refuses safely (retryable when current) if that
                // patch ever went missing.
                cap: *cap,
            };
            SlotStep::StartDecode {
                attempt: decode_attempt,
                source,
            }
        }
        (
            SlotState::Fetching {
                attempt, retries, cap, ..
            },
            SlotEvent::FetchFailed {
                attempt: ev_attempt,
                failure,
            },
        ) => {
            if *attempt != ev_attempt {
                return SlotStep::NoChange;
            }
            let retry_count = *retries;
            entry.state = match failure {
                FetchFailure::Transient(msg) => backoff_or_fail(retry_count, now, msg, *cap),
                FetchFailure::Permanent(msg) => SlotState::Failed {
                    message: msg,
                    disposition: FailureDisposition::Permanent,
                    retries: retry_count + 1,
                },
            };
            // A new Backoff or terminal failure repaints the current slide: the
            // progress view would otherwise keep the last download percentage.
            SlotStep::BudgetDelta { rebuild: true }
        }
        (
            SlotState::Decoding {
                attempt, retries, cap, ..
            },
            SlotEvent::Decoded {
                attempt: ev_attempt,
                result,
            },
        ) => {
            if *attempt != ev_attempt {
                return SlotStep::NoChange;
            }
            let retry_count = *retries;
            match result {
                Ok(decoded) => {
                    let expected_len = (decoded.rgba.width as usize)
                        .saturating_mul(decoded.rgba.height as usize)
                        .saturating_mul(4);
                    if decoded.rgba.width == 0
                        || decoded.rgba.height == 0
                        || decoded.rgba.pixels.len() != expected_len
                        || expected_len > MAX_SINGLE_IMAGE_BYTES
                    {
                        entry.state = SlotState::Failed {
                            message: "image exceeds full-size decode limits".into(),
                            disposition: FailureDisposition::Permanent,
                            retries: retry_count + 1,
                        };
                        return SlotStep::BudgetDelta { rebuild: true };
                    }
                    entry.state = SlotState::Ready {
                        width: decoded.rgba.width,
                        height: decoded.rgba.height,
                        bytes: expected_len,
                        exif: decoded.exif,
                    };
                    SlotStep::DecodedReady { image: decoded.rgba }
                }
                Err(DecodeFailure::Rejected(msg)) => {
                    entry.state = backoff_or_fail(retry_count, now, msg, *cap);
                    SlotStep::BudgetDelta { rebuild: true }
                }
                Err(DecodeFailure::Malformed(msg)) => {
                    // Decrypted server bytes that are not a supported image: re-fetching
                    // returns the same bytes, so the Retry button stays off. Recovery is
                    // leaving the prefetch window (the slot drops when it leaves), or a
                    // synced reload clearing a current failure — staying on the slide
                    // keeps the terminal error, by design.
                    entry.state = SlotState::Failed {
                        message: msg,
                        disposition: FailureDisposition::Permanent,
                        retries: retry_count + 1,
                    };
                    SlotStep::BudgetDelta { rebuild: true }
                }
                Err(DecodeFailure::TooLarge) => {
                    // Issued at the full cap: the image truly does not fit, terminal.
                    // Issued under a reduced cap: retryable — `reconcile` drops a
                    // current `CapLimited` slot back into admission at the full cap
                    // at once, keeping its consumed retries; as a neighbour it
                    // waits for selection.
                    let issued = *cap;
                    entry.state = match issued {
                        CapSource::Promoted | CapSource::Full => SlotState::Failed {
                            message: "image exceeds full-size decode limits".into(),
                            disposition: FailureDisposition::Permanent,
                            retries: retry_count + 1,
                        },
                        CapSource::Estimate => SlotState::Failed {
                            message: "image exceeds decode limits".into(),
                            disposition: FailureDisposition::CapLimited,
                            retries: retry_count + 1,
                        },
                    };
                    SlotStep::BudgetDelta { rebuild: true }
                }
            }
        }
        (
            SlotState::Failed {
                disposition: FailureDisposition::Retryable | FailureDisposition::CapLimited,
                ..
            },
            SlotEvent::Retry,
        ) => SlotStep::ResetToAbsent,
        (SlotState::Fetching { .. }, SlotEvent::Decoded { .. } | SlotEvent::Retry)
        | (
            SlotState::Decoding { .. },
            SlotEvent::FetchProgress { .. }
            | SlotEvent::FetchReady { .. }
            | SlotEvent::FetchFailed { .. }
            | SlotEvent::Retry,
        )
        | (
            SlotState::Backoff { .. } | SlotState::Ready { .. } | SlotState::BudgetSkipped { .. },
            SlotEvent::FetchProgress { .. }
            | SlotEvent::FetchReady { .. }
            | SlotEvent::FetchFailed { .. }
            | SlotEvent::Decoded { .. }
            | SlotEvent::Retry,
        )
        | (
            SlotState::Failed {
                disposition: FailureDisposition::Permanent,
                ..
            },
            SlotEvent::Retry,
        )
        | (
            SlotState::Failed { .. },
            SlotEvent::FetchProgress { .. }
            | SlotEvent::FetchReady { .. }
            | SlotEvent::FetchFailed { .. }
            | SlotEvent::Decoded { .. },
        ) => SlotStep::NoChange,
    }
}
