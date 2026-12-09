//! TOTP code retention (#65) and the shared code-form predicate.

use crate::machine::{AuthState, FormSnapshot};

use super::LoginView;

impl LoginView {
    /// A zeroizing copy of the OTP for a screen that keeps the buffer for correction.
    #[must_use]
    pub fn copy_code(&self) -> zeroize::Zeroizing<String> {
        self.code.copy()
    }

    /// Whether the current submit belongs to the TOTP screen, which retains the typed
    /// code for correction (#65) instead of moving it out and clearing it.
    #[must_use]
    pub fn retains_code_for_correction(&self) -> bool {
        match &self.auth {
            AuthState::SecondFactor(opts) => opts.factors.accepts_code(),
            AuthState::Busy { return_to, .. } | AuthState::Failed { return_to, .. } => {
                matches!(return_to.as_ref(), FormSnapshot::SecondFactor(opts) if opts.factors.accepts_code())
            }
            AuthState::Booting
            | AuthState::Email(_)
            | AuthState::EmailCode { .. }
            | AuthState::Password { .. }
            | AuthState::PasskeyWaiting { .. }
            | AuthState::Recovery { .. }
            | AuthState::RecoveryHelp { .. }
            | AuthState::ChangePassword { .. }
            | AuthState::SignedIn(_)
            | AuthState::SigningOutConfirm(_)
            | AuthState::SigningOutInProgress(_)
            | AuthState::SignOutFailed
            | AuthState::SignOutNotAdmitted(_)
            | AuthState::BootFailed { .. } => false,
        }
    }

    /// Whether this is a retryable failure over a TOTP form. The retained code is
    /// already six digits, so the live-screen complete-to-complete guard would drop
    /// the submit a correcting paste must send; the failed form instead chains
    /// `Retry` and resubmits.
    #[must_use]
    pub(super) fn failed_totp_resubmits_paste(&self) -> bool {
        matches!(
            &self.auth,
            AuthState::Failed { error, return_to }
                if error.retryable()
                    && matches!(return_to.as_ref(), FormSnapshot::SecondFactor(opts) if opts.factors.accepts_code())
        )
    }

    /// Whether the OTP boxes show and take input. The TOTP screen keeps its code for
    /// correction (#65) and accepts the same root paste; its busy screen is inert.
    pub(super) fn on_code_form(&self) -> bool {
        match &self.auth {
            AuthState::EmailCode { .. } => true,
            AuthState::SecondFactor(opts) => opts.factors.accepts_code(),
            AuthState::Failed { error, return_to } if error.kind().restores_form() => match return_to.as_ref() {
                FormSnapshot::EmailCode { .. } => true,
                FormSnapshot::SecondFactor(opts) => opts.factors.accepts_code(),
                FormSnapshot::Email(_)
                | FormSnapshot::Password { .. }
                | FormSnapshot::PasskeyWaiting { .. }
                | FormSnapshot::Recovery { .. }
                | FormSnapshot::ChangePassword { .. } => false,
            },
            AuthState::Booting
            | AuthState::Email(_)
            | AuthState::Password { .. }
            | AuthState::PasskeyWaiting { .. }
            | AuthState::Recovery { .. }
            | AuthState::RecoveryHelp { .. }
            | AuthState::ChangePassword { .. }
            | AuthState::Busy { .. }
            | AuthState::Failed { .. }
            | AuthState::SignedIn(_)
            | AuthState::SigningOutConfirm(_)
            | AuthState::SigningOutInProgress(_)
            | AuthState::SignOutFailed
            | AuthState::SignOutNotAdmitted(_)
            | AuthState::BootFailed { .. } => false,
        }
    }
}
