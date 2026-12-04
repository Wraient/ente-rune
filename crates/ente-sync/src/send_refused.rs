//! Typed engine-send refusals. The command is returned so callers keep ownership
//! of captures such as a fetched plaintext lease instead of forcing a refetch.
use crate::{Command, viewer::ViewerCommand, viewer_execution};

/// Total live or queued `.viewer` files one engine may keep on disk.
pub(crate) const MAX_VIEWER_PLAINTEXT_FILES: usize = 4;
/// True when a new fetch would exceed the engine's plaintext-file bound.
pub(crate) fn viewer_plaintext_full(command: &Command, bound: usize) -> bool {
    matches!(command, Command::Viewer(ViewerCommand::Fetch { .. })) && viewer_execution::plaintext_files() >= bound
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
