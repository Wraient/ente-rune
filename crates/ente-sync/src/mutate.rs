//! Write commands: the placeholder the mutations agent fills next.
//!
//! `MutateRequest` has no public fields, so no caller can construct a no-op write; the
//! command variant and its runner dispatch arm already exist, and the writes agent adds
//! fields and answers here without touching `lib.rs` or the shared command match.

/// No write commands exist in this build. Add fields (and their tagged answers) here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MutateRequest {
    _private: (),
}

/// Dispatches one write request. Nothing can be constructed yet; the arm is the future seam.
pub(crate) fn handle(_request: &MutateRequest) {}
