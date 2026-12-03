//! Password view-owned modes: visibility, focus mirror and empty hint
//! (`docs/design/auth.md` §4). Explicit enums with total steps, never `bool` flags.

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

/// Focus mirror so the caret draws only while focused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasswordEntry {
    Idle,
    Editing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasswordEntryEvent {
    Focused,
    Blurred,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasswordEntryEffect {}

pub fn step_entry(entry: &mut PasswordEntry, event: PasswordEntryEvent) -> Vec<PasswordEntryEffect> {
    match (*entry, event) {
        (PasswordEntry::Idle, PasswordEntryEvent::Focused) => *entry = PasswordEntry::Editing,
        (PasswordEntry::Idle, PasswordEntryEvent::Blurred) => {}
        (PasswordEntry::Editing, PasswordEntryEvent::Focused) => {}
        (PasswordEntry::Editing, PasswordEntryEvent::Blurred) => *entry = PasswordEntry::Idle,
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

/// Char boundary before byte `at`.
pub(crate) fn prev_boundary(text: &str, at: usize) -> usize {
    text.floor_char_boundary(at.saturating_sub(1).min(text.len()))
}

/// Char boundary after byte `at`.
pub(crate) fn next_boundary(text: &str, at: usize) -> usize {
    let mut index = at.saturating_add(1).min(text.len());
    while !text.is_char_boundary(index) && index < text.len() {
        index += 1;
    }
    index
}
