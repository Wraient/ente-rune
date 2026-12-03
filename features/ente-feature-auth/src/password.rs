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
