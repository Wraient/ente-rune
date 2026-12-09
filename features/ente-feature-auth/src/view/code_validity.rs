//! The email-code form's local incomplete hint (`CodeValidity`), split from `view.rs`.

/// Whether the code form shows its local incomplete hint. The machine stays on
/// `EmailCode` for an incomplete submit (`docs/design/auth.md` §3.1, `+ inline
/// "Required" hint`), so the view tracks the attempt: armed by a submit while the
/// buffer holds fewer than six digits, cleared by the next edit (which
/// revalidates from scratch). Official formik behaves the same: `errors.code`
/// is set on submit and cleared by the next `setFieldValue`
/// (`VerifyEmailForm.tsx:26-57`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodeValidity {
    Unchecked,
    Incomplete,
}

/// [`CodeValidity`] transitions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodeValidityEvent {
    /// A digit edit, Backspace/Delete, or paste changed the buffer.
    Edited { complete: bool },
    /// A submit was attempted (primary button, `Enter`, or sixth digit).
    Submitted { complete: bool },
}

/// Total transition for [`CodeValidity`]: any edit resets to `Unchecked`
/// (official formik clears the field error on the next `setFieldValue`,
/// `VerifyEmailForm.tsx:26-57`); only an incomplete submit arms `Incomplete`.
pub fn step_validity(hint: &mut CodeValidity, event: CodeValidityEvent) {
    match (*hint, event) {
        // reason: typing the first digits never hints; only a submit attempt arms it.
        (CodeValidity::Unchecked, CodeValidityEvent::Edited { .. }) => {}
        (CodeValidity::Unchecked, CodeValidityEvent::Submitted { complete: false }) => {
            *hint = CodeValidity::Incomplete;
        }
        (CodeValidity::Unchecked, CodeValidityEvent::Submitted { complete: true }) => {}
        // reason: the next keystroke, delete or paste revalidates from scratch,
        // so a stale `Required` never survives an edit.
        (CodeValidity::Incomplete, CodeValidityEvent::Edited { .. }) => {
            *hint = CodeValidity::Unchecked;
        }
        (CodeValidity::Incomplete, CodeValidityEvent::Submitted { complete: false }) => {}
        (CodeValidity::Incomplete, CodeValidityEvent::Submitted { complete: true }) => {
            *hint = CodeValidity::Unchecked;
        }
    }
}
