//! Post-recovery reset form state on [`LoginView`]: two secure buffers, reveal toggles,
//! confirm validation and the zxcvbn strength estimate. Split from `view.rs` to keep the
//! module under the file-size cap; the fields live on the view itself.

use rune::TextEdit;

use crate::machine::AuthEvent;
use crate::password::{
    NewPasswordValidity, NewPasswordValidityEvent, PasswordShown, PasswordShownEvent, PasswordSlot, PasswordStrength,
    step_new_password_validity, step_shown,
};
use crate::view::{LoginView, ServerErrorEvent, step_server_error};

impl LoginView {
    /// The reset form's secure buffer for `slot`.
    #[must_use]
    pub fn reset_password_edit(&self, slot: PasswordSlot) -> &TextEdit {
        match slot {
            PasswordSlot::New => &self.new_password,
            PasswordSlot::Confirm => &self.confirm_password,
        }
    }

    pub fn reset_password_edit_mut(&mut self, slot: PasswordSlot) -> &mut TextEdit {
        match slot {
            PasswordSlot::New => &mut self.new_password,
            PasswordSlot::Confirm => &mut self.confirm_password,
        }
    }

    #[must_use]
    pub fn reset_password_shown(&self, slot: PasswordSlot) -> PasswordShown {
        match slot {
            PasswordSlot::New => self.new_password_shown,
            PasswordSlot::Confirm => self.confirm_password_shown,
        }
    }

    /// Flip one reset field's reveal toggle, keeping the secure model in sync.
    pub fn toggle_reset_password(&mut self, slot: PasswordSlot) {
        let (shown, edit) = match slot {
            PasswordSlot::New => (&mut self.new_password_shown, &mut self.new_password),
            PasswordSlot::Confirm => (&mut self.confirm_password_shown, &mut self.confirm_password),
        };
        let _ = step_shown(shown, PasswordShownEvent::Toggle);
        edit.set_revealed(*shown == PasswordShown::Shown);
    }

    /// A runtime edit in one reset field: the confirm hint clears when the confirm
    /// field changes (formik clears that field's `setFieldError` on its next change) and
    /// the strength re-estimates on the new password.
    pub fn reset_password_changed(&mut self, slot: PasswordSlot) {
        match slot {
            PasswordSlot::New => {
                self.new_password_strength = PasswordStrength::estimate(&self.new_password.text);
            }
            PasswordSlot::Confirm => {
                step_new_password_validity(&mut self.new_password_hint, NewPasswordValidityEvent::Edited);
                step_server_error(&mut self.server_error, ServerErrorEvent::Edited);
            }
        }
    }

    /// Preset the reset fields (scene fixture / test).
    pub fn set_new_password(&mut self, password: &str) {
        self.new_password.replace_text(password);
        self.new_password_strength = PasswordStrength::estimate(password);
        self.new_password_hint = NewPasswordValidity::Unchecked;
    }

    pub fn set_confirm_password(&mut self, password: &str) {
        self.confirm_password.replace_text(password);
        self.new_password_hint = NewPasswordValidity::Unchecked;
    }

    #[must_use]
    pub fn new_password_strength(&self) -> PasswordStrength {
        self.new_password_strength
    }

    #[must_use]
    pub fn new_password_hint(&self) -> NewPasswordValidity {
        self.new_password_hint
    }

    /// A zeroizing copy of the typed new password for its command. The reset form keeps
    /// both buffers while `Busy`/`Failed` (official formik retains them
    /// `NewPasswordForm.tsx:62-80`), so a retry needs no retyping; `ClearSecrets` wipes
    /// them on success or any exit.
    #[must_use]
    pub fn copy_new_password(&self) -> zeroize::Zeroizing<String> {
        zeroize::Zeroizing::new(self.new_password.text.clone())
    }

    /// The reset form's submit: validate the confirm field and arm its hint, then either
    /// emit the shape-only submit or a no-op submit that only redraws the hint. A weak
    /// password emits nothing (the primary is disabled; Enter must not bypass it).
    pub(super) fn reset_submit(&mut self) -> Vec<AuthEvent> {
        if self.new_password_strength.is_weak() {
            return Vec::new();
        }
        let confirm_empty = self.confirm_password.text.is_empty();
        let matches = self.new_password.text == self.confirm_password.text;
        step_new_password_validity(
            &mut self.new_password_hint,
            NewPasswordValidityEvent::Submitted { confirm_empty, matches },
        );
        if confirm_empty || !matches {
            return vec![AuthEvent::SubmitNewPassword { non_empty: false }];
        }
        vec![AuthEvent::SubmitNewPassword {
            non_empty: !self.new_password.text.is_empty(),
        }]
    }
}
