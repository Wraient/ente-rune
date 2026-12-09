//! Password strength bands and reset confirm hints, split out of `password.rs` so the
//! production module stays under the size budget.

#![forbid(unsafe_code)]

use ente_feature_auth::{NewPasswordValidity, NewPasswordValidityEvent, PasswordStrength, step_new_password_validity};

#[test]
fn strength_matches_the_official_score_bands() {
    assert_eq!(PasswordStrength::estimate(""), PasswordStrength::Weak);
    assert_eq!(PasswordStrength::estimate("password"), PasswordStrength::Weak);
    assert_eq!(
        PasswordStrength::estimate("correct horse battery staple"),
        PasswordStrength::Strong
    );
    assert_eq!(PasswordStrength::Strong.message(), "Password strength: Strong");
}

#[test]
fn confirm_hint_arms_and_clears_like_formik() {
    let mut hint = NewPasswordValidity::Unchecked;
    step_new_password_validity(
        &mut hint,
        NewPasswordValidityEvent::Submitted {
            confirm_empty: true,
            matches: false,
        },
    );
    assert_eq!(hint, NewPasswordValidity::Required);
    step_new_password_validity(&mut hint, NewPasswordValidityEvent::Edited);
    assert_eq!(hint, NewPasswordValidity::Unchecked);
    step_new_password_validity(
        &mut hint,
        NewPasswordValidityEvent::Submitted {
            confirm_empty: false,
            matches: false,
        },
    );
    assert_eq!(hint, NewPasswordValidity::Mismatch);
}
