//! Account settings commands: the placeholder the settings agent fills next.
//!
//! `AccountRequest` has no public fields, so no caller can construct a no-op command; the
//! variant and its dispatch arm exist so a settings flow can land here without touching
//! `lib.rs`.

/// No account commands exist in this build. Add fields (and their tagged answers) here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AccountRequest {
    _private: (),
}

/// Dispatches one account request. Nothing can be constructed yet; the arm is the future seam.
pub(crate) fn handle(_request: &AccountRequest) {}
