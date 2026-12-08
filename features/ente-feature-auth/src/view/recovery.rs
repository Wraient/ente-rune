//! Recovery-key buffer and its empty-hint machine: the account-recovery form owns a
//! plain visible `TextEdit` (the pasted key stays verifiable, exactly like the
//! official textarea), moving nothing out on submit so a correctable
//! `Incorrect recovery key` needs no retyping.

#![forbid(unsafe_code)]

use rune::TextEdit;
use zeroize::Zeroizing;

use super::{LoginView, ServerErrorEvent, step_server_error};
use crate::machine::{AuthEvent, AuthState, FormSnapshot};

/// Whether the recovery form shows its local empty hint. The machine stays on
/// `Recovery` for an empty submit, so the view tracks the attempt: armed by a
/// submit with an empty buffer (official `RecoveryForm.tsx:80-93` sets the
/// `Required` field error), cleared by the next edit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryValidity {
    Unchecked,
    Empty,
}

/// [`RecoveryValidity`] transitions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryValidityEvent {
    /// The recovery buffer was edited.
    Edited,
    /// A submit was attempted (primary button or `Enter`).
    Submitted { non_empty: bool },
}

/// Total transition for [`RecoveryValidity`]: any edit revalidates from scratch
/// (official formik clears the field error on the next `setFieldValue`,
/// `RecoveryForm.tsx:80-93`); only an empty submit arms `Empty`.
pub fn step_recovery_validity(hint: &mut RecoveryValidity, event: RecoveryValidityEvent) {
    match (*hint, event) {
        // reason: typing never hints; only a submit attempt arms it.
        (RecoveryValidity::Unchecked, RecoveryValidityEvent::Edited) => {}
        (RecoveryValidity::Unchecked, RecoveryValidityEvent::Submitted { non_empty: false }) => {
            *hint = RecoveryValidity::Empty;
        }
        (RecoveryValidity::Unchecked, RecoveryValidityEvent::Submitted { non_empty: true }) => {}
        // reason: the next keystroke revalidates from scratch, so a stale
        // `Required` never survives an edit.
        (RecoveryValidity::Empty, RecoveryValidityEvent::Edited) => {
            *hint = RecoveryValidity::Unchecked;
        }
        (RecoveryValidity::Empty, RecoveryValidityEvent::Submitted { .. }) => {}
    }
}

impl LoginView {
    /// A zeroizing copy of the typed recovery key for its `AuthCommand`. The
    /// view buffer stays for correction like the TOTP code (#65): official
    /// formik retains the value (`RecoveryForm.tsx:80-93`), and a 24-word key
    /// must not need retyping after a correctable `Incorrect recovery key`.
    /// Both allocations wipe on drop; `ClearSecrets` wipes the view buffer.
    #[must_use]
    pub fn copy_recovery_key(&self) -> Zeroizing<String> {
        Zeroizing::new(self.recovery.text.clone())
    }

    /// Preset the recovery buffer (scene fixture). `replace_text` wipes the
    /// previous allocation and resets the caret; fixtures never arm the hint.
    pub fn set_recovery_key(&mut self, key: &str) {
        self.recovery.replace_text(key);
        self.recovery_hint = RecoveryValidity::Unchecked;
    }

    #[must_use]
    pub fn recovery_edit(&self) -> &TextEdit {
        &self.recovery
    }

    pub fn recovery_edit_mut(&mut self) -> &mut TextEdit {
        &mut self.recovery
    }

    #[must_use]
    pub fn recovery_hint(&self) -> RecoveryValidity {
        self.recovery_hint
    }

    /// Record a runtime edit to the recovery field: the empty hint revalidates
    /// from scratch and the server error dismisses like formik's
    /// next-`setFieldValue` clear. Wired to the field's `on_input_change`.
    pub fn recovery_changed(&mut self) {
        step_recovery_validity(&mut self.recovery_hint, RecoveryValidityEvent::Edited);
        step_server_error(&mut self.server_error, ServerErrorEvent::Edited);
    }

    pub(super) fn submit_recovery(&self) -> AuthEvent {
        AuthEvent::SubmitRecovery {
            non_empty: !self.recovery.text.is_empty(),
        }
    }

    /// Record a recovery submit attempt against the empty hint.
    pub(super) fn note_recovery_submit(&mut self) {
        let non_empty = !self.recovery.text.is_empty();
        step_recovery_validity(&mut self.recovery_hint, RecoveryValidityEvent::Submitted { non_empty });
    }

    /// The help link's events (`RecoveryForm.tsx:149-160` renders it
    /// unconditionally). A retryable failure over the form chains `Retry`
    /// first like the primary button, so the link stays live after an
    /// `Incorrect recovery key` — the machine ignores `ShowNoRecoveryKeyHelp`
    /// on `Failed`, and that is exactly when the user needs help (round-1
    /// review). Empty means disabled — the screen renders the link regardless,
    /// never hiding it.
    #[must_use]
    pub fn help_events(&self) -> Vec<AuthEvent> {
        match &self.auth {
            AuthState::Recovery {
                kind: crate::machine::RecoveryKind::Account,
                ..
            } => {
                vec![AuthEvent::ShowNoRecoveryKeyHelp]
            }
            AuthState::Failed { error, return_to } if error.kind().restores_form() => {
                match return_to.as_ref() {
                    // reason: the live form keeps its key for correction, so a
                    // retryable failure over it restores the form before
                    // opening help — one click, like the primary button.
                    FormSnapshot::Recovery {
                        kind: crate::machine::RecoveryKind::Account,
                        ..
                    } => {
                        vec![AuthEvent::Retry, AuthEvent::ShowNoRecoveryKeyHelp]
                    }
                    FormSnapshot::Email(_)
                    | FormSnapshot::EmailCode { .. }
                    | FormSnapshot::Password { .. }
                    | FormSnapshot::SecondFactor(_)
                    | FormSnapshot::PasskeyWaiting { .. }
                    | FormSnapshot::Recovery { .. } => Vec::new(),
                }
            }
            AuthState::Email(_)
            | AuthState::EmailCode { .. }
            | AuthState::Password { .. }
            | AuthState::SecondFactor(_)
            | AuthState::PasskeyWaiting { .. }
            | AuthState::Recovery { .. }
            | AuthState::RecoveryHelp { .. }
            | AuthState::Booting
            | AuthState::Busy { .. }
            | AuthState::Failed { .. }
            | AuthState::SignedIn(_)
            | AuthState::SigningOutConfirm(_)
            | AuthState::SigningOutInProgress(_)
            | AuthState::SignOutFailed
            | AuthState::SignOutNotAdmitted(_)
            | AuthState::BootFailed { .. } => Vec::new(),
        }
    }
}
