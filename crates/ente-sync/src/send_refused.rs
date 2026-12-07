//! Typed engine-send refusals. The command is returned so callers keep ownership
//! of captures such as a fetched plaintext lease instead of forcing a refetch.
use crate::{Command, viewer::ViewerCommand, viewer_execution};

/// Total live, queued-for-deletion or reserved `.viewer` files the process-wide
/// registry allows.
pub(crate) const MAX_VIEWER_PLAINTEXT_FILES: usize = 4;
/// Reserves the slot a Fetch will fill and moves the owned reservation into the
/// command. Returns false at the bound; the command then carries no reservation.
/// Runs after the command channel admitted the send, so a refused command never
/// retains a slot.
pub(crate) fn reserve_fetch_plaintext(command: &mut Command, bound: usize) -> bool {
    let Command::Viewer(ViewerCommand::Fetch { reservation, .. }) = command else {
        return true;
    };
    let Some(slot) = viewer_execution::reserve_plaintext(bound) else {
        return false;
    };
    *reservation = Some(slot);
    true
}

/// A command refused before admission, returned with a typed reason so callers
/// keep ownership of captures such as a fetched plaintext lease.
pub struct SendRefused {
    pub command: Command,
    pub reason: SendRefusal,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendRefusal {
    AuthPayloadTooLarge,
    AuthResultsUndrained,
    ViewerRepliesUndrained,
    ViewerWakesUndrained,
    ViewerPlaintextBound,
    QueryAnswersUndrained,
    QueueFullOrClosed,
}
impl SendRefusal {
    fn message(self) -> &'static str {
        match self {
            Self::AuthPayloadTooLarge => "auth payload exceeds the 8 KiB allocation budget",
            Self::AuthResultsUndrained => "drain auth results before sending more requests",
            Self::ViewerRepliesUndrained => "drain viewer replies before issuing more work",
            Self::ViewerWakesUndrained => "drain viewer wakes before arming more timers",
            Self::ViewerPlaintextBound => "release fetched viewer plaintext before fetching more",
            Self::QueryAnswersUndrained => "drain query answers before sending more queries",
            Self::QueueFullOrClosed => "engine command queue full or closed",
        }
    }
}
impl std::fmt::Display for SendRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.reason.message())
    }
}
// No command in Debug: commands may carry credentials.
impl std::fmt::Debug for SendRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SendRefused")
            .field("reason", &self.reason)
            .finish_non_exhaustive()
    }
}
impl std::error::Error for SendRefused {}
