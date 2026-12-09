//! Password view-owned modes: visibility and the empty hint (`docs/design/auth.md`
//! §4). Explicit enums with total steps, never `bool` flags. The buffer itself,
//! the caret, selection and focus live in Rune's secure `TextEdit` now: typing,
//! paste, Ctrl/Cmd+A, word delete and IME come from the framework, so there is
//! no focus-mirror or caret machine here anymore.

#![forbid(unsafe_code)]

/// Visibility: the show/hide toggle (`TextField.tsx:145-164`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasswordShown {
    Hidden,
    Shown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasswordShownEvent {
    Toggle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasswordShownEffect {}

pub fn step_shown(shown: &mut PasswordShown, event: PasswordShownEvent) -> Vec<PasswordShownEffect> {
    match (*shown, event) {
        (PasswordShown::Hidden, PasswordShownEvent::Toggle) => *shown = PasswordShown::Shown,
        (PasswordShown::Shown, PasswordShownEvent::Toggle) => *shown = PasswordShown::Hidden,
    }
    Vec::new()
}

/// Empty hint: armed by an empty submit, cleared by the next edit
/// (`VerifyMasterPasswordForm.tsx:56-58`; formik clears on next `setFieldValue`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasswordValidity {
    Unchecked,
    Empty,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasswordValidityEvent {
    Edited { non_empty: bool },
    Submitted { non_empty: bool },
}

pub fn step_password_validity(hint: &mut PasswordValidity, event: PasswordValidityEvent) {
    match (*hint, event) {
        // reason: typing never hints; only a submit attempt arms it.
        (PasswordValidity::Unchecked, PasswordValidityEvent::Edited { .. }) => {}
        (PasswordValidity::Unchecked, PasswordValidityEvent::Submitted { non_empty: false }) => {
            *hint = PasswordValidity::Empty;
        }
        (PasswordValidity::Unchecked, PasswordValidityEvent::Submitted { non_empty: true }) => {}
        // reason: the next edit revalidates from scratch.
        (PasswordValidity::Empty, PasswordValidityEvent::Edited { .. }) => {
            *hint = PasswordValidity::Unchecked;
        }
        (PasswordValidity::Empty, PasswordValidityEvent::Submitted { non_empty: false }) => {}
        (PasswordValidity::Empty, PasswordValidityEvent::Submitted { non_empty: true }) => {
            *hint = PasswordValidity::Unchecked;
        }
    }
}

/// Which secure field of the post-recovery reset form an action addresses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasswordSlot {
    New,
    Confirm,
}

/// Official `estimatePasswordStrength` (`web/packages/accounts/utils/password.ts:5-21` at
/// ente `82415ed`): zxcvbn score < 2 is weak, score 2 is moderate, 3+ strong; empty is weak.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasswordStrength {
    Weak,
    Moderate,
    Strong,
}

impl PasswordStrength {
    #[must_use]
    pub fn estimate(password: &str) -> Self {
        if password.is_empty() {
            return Self::Weak;
        }
        match u8::from(zxcvbn::zxcvbn(password, &[]).score()) {
            0 | 1 => Self::Weak,
            2 => Self::Moderate,
            // reason: zxcvbn's score is 0-4; 3 and 4 are both `strong`.
            _ => Self::Strong,
        }
    }

    /// Official `password_strength_{weak,moderate,strong}` copy
    /// (`web/packages/base/locales/en-US/translation.json`).
    #[must_use]
    pub const fn message(self) -> &'static str {
        match self {
            Self::Weak => "Password strength: Weak",
            Self::Moderate => "Password strength: Moderate",
            Self::Strong => "Password strength: Strong",
        }
    }

    #[must_use]
    pub const fn is_weak(self) -> bool {
        matches!(self, Self::Weak)
    }
}

/// Confirm-field validation for the reset form (`NewPasswordForm.tsx:62-80` at ente
/// `82415ed`): an empty confirm shows `Required`, a differing one `Passwords don't match`;
/// the next edit clears either (formik's `setFieldValue`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NewPasswordValidity {
    Unchecked,
    Required,
    Mismatch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NewPasswordValidityEvent {
    Edited,
    Submitted { confirm_empty: bool, matches: bool },
}

pub fn step_new_password_validity(hint: &mut NewPasswordValidity, event: NewPasswordValidityEvent) {
    match (*hint, event) {
        (NewPasswordValidity::Unchecked, NewPasswordValidityEvent::Edited) => {}
        (
            NewPasswordValidity::Unchecked,
            NewPasswordValidityEvent::Submitted {
                confirm_empty: true, ..
            },
        ) => {
            *hint = NewPasswordValidity::Required;
        }
        (
            NewPasswordValidity::Unchecked,
            NewPasswordValidityEvent::Submitted {
                confirm_empty: false,
                matches: false,
            },
        ) => *hint = NewPasswordValidity::Mismatch,
        (
            NewPasswordValidity::Unchecked,
            NewPasswordValidityEvent::Submitted {
                confirm_empty: false,
                matches: true,
            },
        ) => {}
        // reason: the next keystroke revalidates from scratch, like formik.
        (NewPasswordValidity::Required | NewPasswordValidity::Mismatch, NewPasswordValidityEvent::Edited) => {
            *hint = NewPasswordValidity::Unchecked;
        }
        (
            NewPasswordValidity::Required | NewPasswordValidity::Mismatch,
            NewPasswordValidityEvent::Submitted {
                confirm_empty: true, ..
            },
        ) => *hint = NewPasswordValidity::Required,
        (
            NewPasswordValidity::Required | NewPasswordValidity::Mismatch,
            NewPasswordValidityEvent::Submitted {
                confirm_empty: false,
                matches,
            },
        ) => {
            *hint = if matches {
                NewPasswordValidity::Unchecked
            } else {
                NewPasswordValidity::Mismatch
            }
        }
    }
}
