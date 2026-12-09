//! Shared thumbnail request identities, fenced per consumer.
//!
//! The gallery timeline and the albums overview fetch through one engine scheduler.
//! Features never depend on each other (ARCHITECTURE.md), so the request identity they
//! share lives here: every batch names its [`ThumbOwner`], answers echo it, and the
//! scheduler fences generations per owner. One feature's album cover never supersedes or
//! cancels the other feature's timeline tile for the same file, and a fence by one
//! never drops the other's jobs.

#![forbid(unsafe_code)]

/// One thumbnail request: the file plus the per-attempt token its admission minted.
/// Answers echo the token, so a drop → re-admit at the same generation can never mistake
/// the old request's answer for the new one.
///
/// Requests from different consumers share one engine scheduler but never share an
/// identity: every batch names its [`ThumbOwner`], answers echo it, and the scheduler
/// fences generations per owner. The gallery and the albums overview fetch through the
/// same queue without superseding each other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThumbRequest {
    pub id: i64,
    pub token: u64,
}

/// A thumbnail consumer identity allocated by the engine, unique within one engine
/// handle. Each feature that fetches thumbnails (the gallery timeline, the albums
/// overview) obtains one and uses it for all its requests; answers echo it, so two
/// features that request the same file with equal generations and tokens still receive
/// recognizable answers, and a fence by one feature never drops the other's jobs.
/// Mirrors [`crate::QueryOwner`]; tickets (attempt tokens) stay unique within an owner.
///
/// `Default` is the unallocated owner (real owners start at 1): tests that drive the
/// machine without a linked engine use it; production always holds an allocated one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ThumbOwner(u64);

impl ThumbOwner {
    pub(crate) const fn from_engine(value: u64) -> Self {
        Self(value)
    }

    #[cfg(test)]
    pub(crate) const fn test(value: u64) -> Self {
        Self(value)
    }
}

/// Raises one thumbnail consumer's fence; other consumers keep their own.
pub(super) fn fence_thumb_generation(
    generations: &std::sync::Mutex<std::collections::HashMap<ThumbOwner, u64>>,
    owner: ThumbOwner,
    generation: u64,
) {
    let mut fenced = super::lock(generations);
    let current = fenced.get(&owner).copied().unwrap_or(0);
    if generation > current {
        fenced.insert(owner, generation);
    }
}
