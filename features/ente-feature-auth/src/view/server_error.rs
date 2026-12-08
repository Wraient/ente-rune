//! Whether a machine `Failed` message still shows: view-owned dismissal of a stale
//! server copy, shared by every first-factor and recovery form.

#![forbid(unsafe_code)]

/// Whether a machine `Failed` message still shows. The machine stays `Failed`
/// until `Retry`/`Back`, but official formik clears the field error on the
/// first keystroke (`VerifyMasterPasswordForm.tsx:50-76`,
/// `VerifyEmailForm.tsx:26-57`, `LoginForm.tsx`): the view hides the stale
/// copy on the next edit instead of showing it under fixed-up input. A
/// fix-and-resubmit still chains `Retry` through
/// [`LoginView::primary_events`](super::LoginView::primary_events), so hiding
/// is display-only.
///
/// Read only under [`AuthState::Failed`](crate::machine::AuthState::Failed):
/// the screens fall back to their local hint otherwise, so a stale `Dismissed`
/// from an earlier failure can never hide a future message — entering `Failed`
/// re-arms `Fresh`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerError {
    Fresh,
    Dismissed,
}

/// [`ServerError`] transitions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerErrorEvent {
    /// The machine entered `Failed`.
    Arrived,
    /// The failed form's buffer was edited.
    Edited,
}

/// Total transition for [`ServerError`]: arriving (re)shows a failure;
/// any edit dismisses it until the next failure.
pub fn step_server_error(visibility: &mut ServerError, event: ServerErrorEvent) {
    match (*visibility, event) {
        (ServerError::Fresh, ServerErrorEvent::Arrived) => {}
        (ServerError::Fresh, ServerErrorEvent::Edited) => *visibility = ServerError::Dismissed,
        (ServerError::Dismissed, ServerErrorEvent::Arrived) => *visibility = ServerError::Fresh,
        (ServerError::Dismissed, ServerErrorEvent::Edited) => {}
    }
}
