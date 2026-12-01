//! Pure UI-facing auth transitions; credentials never enter this model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuthState {
    SignedOut,
    Busy,
    EmailCode,
    Password,
    SecondFactor {
        totp: bool,
        passkey_url: Option<String>,
    },
    SignedIn {
        user_id: i64,
        resumed: bool,
    },
    /// Logout could not finish. Either the durable sign-out record could not be written, so
    /// nothing was revoked or removed, or the local credentials could not be removed (the
    /// record stays, so the session is never resumed). Sending `Logout` again retries.
    SignOutFailed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuthEvent {
    Start,
    SubmitPassword,
    SubmitEmailCode,
    SubmitTotp,
    Challenge(AuthState),
    Authenticated { user_id: i64, resumed: bool },
    Logout,
    SignOutFailed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthEffect {
    Start,
    Password,
    EmailCode,
    Totp,
    Logout,
}

/// Invalid inputs have no effect; the caller may present a validation error.
pub fn step(state: &AuthState, event: AuthEvent) -> (AuthState, Option<AuthEffect>) {
    match (state, event) {
        (
            AuthState::SignedOut | AuthState::EmailCode | AuthState::Password | AuthState::SecondFactor { .. },
            AuthEvent::Start,
        ) => (AuthState::Busy, Some(AuthEffect::Start)),
        (AuthState::Password, AuthEvent::SubmitPassword) => (AuthState::Busy, Some(AuthEffect::Password)),
        (AuthState::EmailCode, AuthEvent::SubmitEmailCode) => (AuthState::Busy, Some(AuthEffect::EmailCode)),
        (AuthState::SecondFactor { totp: true, .. }, AuthEvent::SubmitTotp) => {
            (AuthState::Busy, Some(AuthEffect::Totp))
        }
        (AuthState::Busy, AuthEvent::Challenge(next)) => (next, None),
        (AuthState::Busy, AuthEvent::Authenticated { user_id, resumed }) => {
            (AuthState::SignedIn { user_id, resumed }, None)
        }
        (_, AuthEvent::Logout) => (AuthState::SignedOut, Some(AuthEffect::Logout)),
        (_, AuthEvent::SignOutFailed) => (AuthState::SignOutFailed, None),
        _ => (state.clone(), None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn srp_and_second_factor_journey() {
        let (state, effect) = step(&AuthState::SignedOut, AuthEvent::Start);
        assert_eq!(effect, Some(AuthEffect::Start));
        let (state, _) = step(&state, AuthEvent::Challenge(AuthState::Password));
        let (state, effect) = step(&state, AuthEvent::SubmitPassword);
        assert_eq!(effect, Some(AuthEffect::Password));
        let (state, _) = step(
            &state,
            AuthEvent::Challenge(AuthState::SecondFactor {
                totp: true,
                passkey_url: None,
            }),
        );
        let (state, effect) = step(&state, AuthEvent::SubmitTotp);
        assert_eq!(effect, Some(AuthEffect::Totp));
        let (state, _) = step(
            &state,
            AuthEvent::Authenticated {
                user_id: 1,
                resumed: false,
            },
        );
        assert_eq!(
            state,
            AuthState::SignedIn {
                user_id: 1,
                resumed: false
            }
        );
        assert_eq!(step(&state, AuthEvent::Logout).0, AuthState::SignedOut);
    }
    #[test]
    fn legacy_email_then_password_and_invalid_codes() {
        assert_eq!(
            step(&AuthState::SignedOut, AuthEvent::SubmitTotp),
            (AuthState::SignedOut, None)
        );
        let (state, _) = step(&AuthState::Busy, AuthEvent::Challenge(AuthState::EmailCode));
        assert_eq!(step(&state, AuthEvent::SubmitEmailCode).1, Some(AuthEffect::EmailCode));
        assert_eq!(step(&state, AuthEvent::SubmitPassword).1, None);
        let passkey = AuthState::SecondFactor {
            totp: false,
            passkey_url: Some("https://accounts.ente.io".into()),
        };
        assert_eq!(step(&passkey, AuthEvent::SubmitTotp).1, None);
    }
    #[test]
    fn failed_sign_out_blocks_login_until_logout_is_retried() {
        let failed = step(&AuthState::SignedOut, AuthEvent::SignOutFailed).0;
        assert_eq!(failed, AuthState::SignOutFailed);
        assert_eq!(step(&failed, AuthEvent::Start), (AuthState::SignOutFailed, None));
        assert_eq!(step(&failed, AuthEvent::Logout).0, AuthState::SignedOut);
    }
}
