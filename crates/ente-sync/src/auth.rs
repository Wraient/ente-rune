//! Pure UI-facing auth transitions; credentials never enter this model.
use zeroize::Zeroizing;

/// Validated HTTP(S) browser target. Session identifiers redact in Debug and zeroize
/// on drop, including clones retained for browser handoff.
#[derive(Clone, PartialEq, Eq)]
pub struct PasskeyUrl(Zeroizing<String>);
impl std::fmt::Debug for PasskeyUrl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PasskeyUrl(\"[REDACTED]\")")
    }
}
impl PasskeyUrl {
    pub fn parse(value: String) -> Option<Self> {
        let value = Zeroizing::new(value);
        let parsed = url::Url::parse(&value).ok()?;
        let allowed = matches!(parsed.scheme(), "http" | "https") && parsed.has_host();
        let normalized = Zeroizing::new(String::from(parsed));
        allowed.then_some(Self(normalized))
    }
}
impl std::ops::Deref for PasskeyUrl {
    type Target = str;
    fn deref(&self) -> &str {
        self.0.as_str()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TwoFactorType {
    Totp,
    Passkey,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuthState {
    SignedOut,
    Busy,
    EmailCode,
    Password,
    SecondFactor {
        totp: bool,
        passkey_url: Option<PasskeyUrl>,
    },
    /// `GET /users/two-factor/recover` answered: the flow holds the envelope the
    /// recovery key decrypts (`web/packages/accounts/pages/two-factor/recover.tsx:64-90`).
    TwoFactorRecoveryReady {
        kind: TwoFactorType,
    },
    SignedIn {
        user_id: i64,
        resumed: bool,
    },
    /// Logout could not finish. Either the durable sign-out record could not be written, so
    /// nothing was revoked or removed, or the local credentials could not be removed (the
    /// record stays, so the session is never resumed). Sending `Logout` again retries.
    SignOutFailed,
    /// Account recovery can proceed: the flow holds the auth response the
    /// recovery key decrypts (`web/packages/accounts/pages/recover.tsx:34-58`
    /// at ente rev `82415ed`). Invariant: the retained challenge is always a
    /// `Password(Some)` snapshot, so leaving recovery for the password or
    /// email screens keeps sign-in working (`Start` builds a fresh flow,
    /// `SubmitPassword` unlocks the held response).
    AccountRecoveryReady,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuthEvent {
    Start,
    SubmitPassword,
    SubmitEmailCode,
    SubmitTotp,
    PollPasskey,
    Resend,
    Auxiliary,
    /// The post-recovery reset is allowed only from a signed-in session that still holds
    /// the recovery key attributes (`FlowState::PasswordReset`).
    ChangePassword,
    Challenge(AuthState),
    Authenticated {
        user_id: i64,
        resumed: bool,
    },
    Logout,
    SignOutFailed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthEffect {
    PollPasskey,
    Resend,
    Auxiliary,
    Start,
    Password,
    EmailCode,
    Totp,
    ChangePassword,
    Logout,
}

/// Invalid inputs have no effect; the caller may present a validation error.
// New State/Event variants must be answered here explicitly, never by a wildcard:
// the outer match is on the event enum and every inner match is on the state
// enum, so a new variant fails to compile instead of falling through.
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub fn step(state: &AuthState, event: AuthEvent) -> (AuthState, Option<AuthEffect>) {
    match event {
        AuthEvent::Start => match state {
            AuthState::SignedOut
            | AuthState::EmailCode
            | AuthState::Password
            | AuthState::SecondFactor { .. }
            | AuthState::TwoFactorRecoveryReady { .. }
            | AuthState::AccountRecoveryReady => (AuthState::Busy, Some(AuthEffect::Start)),
            AuthState::Busy | AuthState::SignedIn { .. } | AuthState::SignOutFailed => (state.clone(), None),
        },
        AuthEvent::SubmitPassword => match state {
            // `AccountRecoveryReady` holds the same `Password(Some)` snapshot
            // the recovery challenge came from, so signing in with the password
            // after `Go back` unlocks that response (`docs/design/auth.md`
            // §2.1); `Start` below always builds a fresh flow instead.
            AuthState::Password | AuthState::AccountRecoveryReady => (AuthState::Busy, Some(AuthEffect::Password)),
            AuthState::SignedOut
            | AuthState::Busy
            | AuthState::EmailCode
            | AuthState::SecondFactor { .. }
            | AuthState::TwoFactorRecoveryReady { .. }
            | AuthState::SignedIn { .. }
            | AuthState::SignOutFailed => (state.clone(), None),
        },
        AuthEvent::SubmitEmailCode => match state {
            AuthState::EmailCode => (AuthState::Busy, Some(AuthEffect::EmailCode)),
            AuthState::SignedOut
            | AuthState::Busy
            | AuthState::Password
            | AuthState::SecondFactor { .. }
            | AuthState::TwoFactorRecoveryReady { .. }
            | AuthState::SignedIn { .. }
            | AuthState::SignOutFailed
            | AuthState::AccountRecoveryReady => (state.clone(), None),
        },
        AuthEvent::SubmitTotp => match state {
            // `Go back` from the recovery form leaves the engine holding the original
            // challenge beside the envelope, so the factor still completes.
            AuthState::SecondFactor { totp: true, .. }
            | AuthState::TwoFactorRecoveryReady {
                kind: TwoFactorType::Totp,
            } => (AuthState::Busy, Some(AuthEffect::Totp)),
            AuthState::SignedOut
            | AuthState::Busy
            | AuthState::EmailCode
            | AuthState::Password
            | AuthState::SecondFactor { .. }
            | AuthState::TwoFactorRecoveryReady { .. }
            | AuthState::SignedIn { .. }
            | AuthState::SignOutFailed
            | AuthState::AccountRecoveryReady => (state.clone(), None),
        },
        AuthEvent::PollPasskey => match state {
            AuthState::SecondFactor {
                passkey_url: Some(_), ..
            }
            | AuthState::TwoFactorRecoveryReady {
                kind: TwoFactorType::Passkey,
            } => (AuthState::Busy, Some(AuthEffect::PollPasskey)),
            AuthState::SignedOut
            | AuthState::Busy
            | AuthState::EmailCode
            | AuthState::Password
            | AuthState::SecondFactor { passkey_url: None, .. }
            | AuthState::TwoFactorRecoveryReady { .. }
            | AuthState::SignedIn { .. }
            | AuthState::SignOutFailed
            | AuthState::AccountRecoveryReady => (state.clone(), None),
        },
        AuthEvent::Resend => match state {
            AuthState::EmailCode => (AuthState::Busy, Some(AuthEffect::Resend)),
            AuthState::SignedOut
            | AuthState::Busy
            | AuthState::Password
            | AuthState::SecondFactor { .. }
            | AuthState::TwoFactorRecoveryReady { .. }
            | AuthState::SignedIn { .. }
            | AuthState::SignOutFailed
            | AuthState::AccountRecoveryReady => (state.clone(), None),
        },
        AuthEvent::Auxiliary => match state {
            AuthState::SignedOut
            | AuthState::EmailCode
            | AuthState::Password
            | AuthState::SecondFactor { .. }
            | AuthState::TwoFactorRecoveryReady { .. }
            | AuthState::SignedIn { .. }
            | AuthState::AccountRecoveryReady => (AuthState::Busy, Some(AuthEffect::Auxiliary)),
            AuthState::Busy | AuthState::SignOutFailed => (state.clone(), None),
        },
        AuthEvent::ChangePassword => match state {
            AuthState::SignedIn { .. } => (AuthState::Busy, Some(AuthEffect::ChangePassword)),
            AuthState::SignedOut
            | AuthState::Busy
            | AuthState::EmailCode
            | AuthState::Password
            | AuthState::SecondFactor { .. }
            | AuthState::TwoFactorRecoveryReady { .. }
            | AuthState::SignOutFailed
            | AuthState::AccountRecoveryReady => (state.clone(), None),
        },
        AuthEvent::Challenge(next) => match state {
            AuthState::Busy => (next, None),
            AuthState::SignedOut
            | AuthState::EmailCode
            | AuthState::Password
            | AuthState::SecondFactor { .. }
            | AuthState::TwoFactorRecoveryReady { .. }
            | AuthState::SignedIn { .. }
            | AuthState::SignOutFailed
            | AuthState::AccountRecoveryReady => (state.clone(), None),
        },
        AuthEvent::Authenticated { user_id, resumed } => match state {
            AuthState::Busy => (AuthState::SignedIn { user_id, resumed }, None),
            AuthState::SignedOut
            | AuthState::EmailCode
            | AuthState::Password
            | AuthState::SecondFactor { .. }
            | AuthState::TwoFactorRecoveryReady { .. }
            | AuthState::SignedIn { .. }
            | AuthState::SignOutFailed
            | AuthState::AccountRecoveryReady => (state.clone(), None),
        },
        AuthEvent::Logout => match state {
            AuthState::SignedOut
            | AuthState::Busy
            | AuthState::EmailCode
            | AuthState::Password
            | AuthState::SecondFactor { .. }
            | AuthState::TwoFactorRecoveryReady { .. }
            | AuthState::SignedIn { .. }
            | AuthState::SignOutFailed
            | AuthState::AccountRecoveryReady => (AuthState::SignedOut, Some(AuthEffect::Logout)),
        },
        AuthEvent::SignOutFailed => match state {
            AuthState::SignedOut
            | AuthState::Busy
            | AuthState::EmailCode
            | AuthState::Password
            | AuthState::SecondFactor { .. }
            | AuthState::TwoFactorRecoveryReady { .. }
            | AuthState::SignedIn { .. }
            | AuthState::SignOutFailed
            | AuthState::AccountRecoveryReady => (AuthState::SignOutFailed, None),
        },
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
            passkey_url: PasskeyUrl::parse("https://accounts.ente.io".into()),
        };
        assert_eq!(step(&passkey, AuthEvent::SubmitTotp).1, None);
    }
    #[test]
    fn recovery_ready_accepts_its_own_factor_after_go_back() {
        // `Go back` restores the second-factor screen without sending a command;
        // the engine retains the original challenge, so its factor still works.
        assert_eq!(
            step(
                &AuthState::TwoFactorRecoveryReady {
                    kind: TwoFactorType::Totp,
                },
                AuthEvent::SubmitTotp,
            ),
            (AuthState::Busy, Some(AuthEffect::Totp))
        );
        assert_eq!(
            step(
                &AuthState::TwoFactorRecoveryReady {
                    kind: TwoFactorType::Passkey,
                },
                AuthEvent::PollPasskey,
            ),
            (AuthState::Busy, Some(AuthEffect::PollPasskey))
        );
        // The other factor stays unreachable from this challenge.
        assert_eq!(
            step(
                &AuthState::TwoFactorRecoveryReady {
                    kind: TwoFactorType::Passkey,
                },
                AuthEvent::SubmitTotp,
            ),
            (
                AuthState::TwoFactorRecoveryReady {
                    kind: TwoFactorType::Passkey,
                },
                None,
            )
        );
    }

    #[test]
    fn failed_sign_out_blocks_login_until_logout_is_retried() {
        let failed = step(&AuthState::SignedOut, AuthEvent::SignOutFailed).0;
        assert_eq!(failed, AuthState::SignOutFailed);
        assert_eq!(step(&failed, AuthEvent::Start), (AuthState::SignOutFailed, None));
        assert_eq!(step(&failed, AuthEvent::Logout).0, AuthState::SignedOut);
    }
}
