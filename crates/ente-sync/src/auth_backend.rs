//! Vendored login protocol, executed on an owned snapshot of the surviving challenge.
use crate::{
    AuthCommand, AuthFailureKind, AuthOutcome,
    auth::AuthState,
    auth_execution::{Answer, FlowState},
};
use ente_accounts::{
    AccountsClient, AuthenticatedAccount, ChangePasswordParams, Error as AccountsError,
    login::{LoginFlow, LoginStep},
};
use zeroize::Zeroizing;

pub(crate) type Result<T> = std::result::Result<T, AuthFailureKind>;

impl From<AccountsError> for AuthFailureKind {
    fn from(error: AccountsError) -> Self {
        match &error {
            AccountsError::IncorrectPassword => Self::IncorrectPassword,
            AccountsError::IncorrectEmailVerificationCode => Self::IncorrectEmailCode,
            AccountsError::EmailVerificationCodeExpired => Self::EmailCodeExpired,
            AccountsError::EmailVerificationRateLimited => Self::EmailRateLimited,
            AccountsError::IncorrectTotp => Self::IncorrectTotp,
            AccountsError::TotpRateLimited => Self::TotpRateLimited,
            AccountsError::IncorrectRecoveryKey | AccountsError::MalformedRecoveryKey => Self::IncorrectRecoveryKey,
            AccountsError::TwoFactorRecoveryNotConfigured => Self::TwoFactorRecoveryNotConfigured,
            AccountsError::InsufficientMemory => Self::InsufficientMemory,
            AccountsError::SrpSessionExpired
            | AccountsError::SecondFactorSessionExpired
            | AccountsError::SessionInvalid => Self::SessionExpired,
            AccountsError::NotRegistered => Self::NotRegistered,
            AccountsError::SignupIncomplete => Self::SignupIncomplete,
            AccountsError::Http(ente_core::http::Error::Network(_)) => Self::Network,
            _ => Self::Other,
        }
    }
}

pub(crate) enum Output {
    Answer(Answer),
    Commit(Box<AuthenticatedAccount>),
    Reset(
        std::sync::Arc<crate::session::Client>,
        Box<ente_accounts::KeyAttributes>,
    ),
    /// Account recovery signs in and then owes the password reset
    /// (`web/packages/accounts/pages/recover.tsx:60-78` at ente `82415ed`).
    CommitForPasswordReset(Box<AuthenticatedAccount>),
}

pub(crate) async fn execute(
    client: &AccountsClient,
    session: FlowState,
    command: AuthCommand,
) -> anyhow::Result<Output> {
    execute_typed(client, session, command)
        .await
        .map_err(anyhow::Error::new)
}

async fn execute_typed(client: &AccountsClient, session: FlowState, command: AuthCommand) -> Result<Output> {
    if let AuthCommand::ChangePassword(password) = command {
        return change_password(client, session, password).await;
    }
    let mut flow = match session {
        FlowState::Empty => None,
        FlowState::Ready(f) => Some(f),
        // reason: the reset flow only answers `ChangePassword` (handled above); any other
        // command there is a misrouted request, never a login step.
        FlowState::PasswordReset(_) => return Err(AuthFailureKind::Other),
    };
    let result = match command {
        AuthCommand::LoginStart { email } => {
            let (new, step) = LoginFlow::start(client, email).await?;
            flow = Some(Box::new(new));
            Some(step)
        }
        AuthCommand::Password(password) => Some(
            flow.as_mut()
                .ok_or(AuthFailureKind::Other)?
                .submit_password(client, &password)
                .await?,
        ),
        AuthCommand::Code(code) => Some(
            // One command serves both code screens: `LoginFlow::submit_code` routes an
            // email OTT or a TOTP code by its flow state (`login.rs:107-122`), and the
            // TOTP branch calls `client.verify_totp` (`client.rs:419-440`).
            flow.as_mut()
                .ok_or(AuthFailureKind::Other)?
                .submit_code(client, &code)
                .await?,
        ),
        AuthCommand::PollPasskey | AuthCommand::PasskeyDeepLink(_) => {
            // Official web/packages/accounts/components/LoginComponents.tsx:119-134
            // (82415edd): manual check queries the active challenge; URL payloads are untrusted.
            flow.as_mut()
                .ok_or(AuthFailureKind::Other)?
                .poll_passkey(client)
                .await?
        }
        AuthCommand::Resend => {
            flow.as_ref().ok_or(AuthFailureKind::Other)?.resend_code(client).await?;
            return Ok(Output::Answer(Answer::Resent));
        }
        AuthCommand::StartAccountRecovery => {
            // Official `web/packages/accounts/pages/recover.tsx:34-58` at ente
            // `82415ed`: with an auth response held the recovery form opens with
            // no round-trip; the SRP path holds none yet, so exactly one login
            // OTT goes out first (`recover.tsx:42-47`).
            let mut flow = flow.ok_or(AuthFailureKind::Other)?;
            if flow.has_auth_response() {
                return Ok(Output::Answer(Answer::Challenge(AuthState::AccountRecoveryReady, flow)));
            }
            return match flow.send_recovery_ott(client).await? {
                LoginStep::EmailCode => Ok(Output::Answer(Answer::Challenge(AuthState::EmailCode, flow))),
                LoginStep::Password
                | LoginStep::SecondFactor { .. }
                | LoginStep::SecondFactorRecovery
                | LoginStep::Complete(_) => {
                    // reason: `send_recovery_ott` only ever yields `EmailCode`;
                    // any other step is a protocol violation, never a code submit.
                    Err(AuthFailureKind::Other)
                }
            };
        }
        AuthCommand::Recovery(key) => {
            // Official `recover.tsx:60-78`: the recovery key decrypts the held
            // response locally; any failure is the field error, never a page.
            // Second-factor recovery shares the command but holds the envelope
            // from `GET /users/two-factor/recover` instead
            // (`two-factor/recover.tsx:66-140`).
            let mut flow = flow.ok_or(AuthFailureKind::Other)?;
            if flow.two_factor_recovery_pending() {
                return match flow.finish_two_factor_recovery(client, &key).await? {
                    LoginStep::Complete(account) => Ok(Output::Commit(account)),
                    // The email-OTT path holds no KEK, so removal continues at the
                    // password step (`two-factor/recover.tsx:110` → `/credentials`).
                    LoginStep::Password => Ok(Output::Answer(Answer::Challenge(AuthState::Password, flow))),
                    // reason: the key leg either unlocks or defers to the password
                    // step; anything else would strand the recovery form busy.
                    LoginStep::EmailCode | LoginStep::SecondFactor { .. } | LoginStep::SecondFactorRecovery => {
                        Err(AuthFailureKind::Other)
                    }
                };
            }
            return match flow.recover_with_key(&key)? {
                // Account recovery signs in, then the official app routes to
                // `/change-password?op=reset` (`recover.tsx:71`); keep what the reset needs.
                LoginStep::Complete(account) => Ok(Output::CommitForPasswordReset(account)),
                LoginStep::EmailCode
                | LoginStep::Password
                | LoginStep::SecondFactor { .. }
                | LoginStep::SecondFactorRecovery => {
                    // reason: `recover_with_key` only ever completes; anything
                    // else would leave the recovery form busy with no answer.
                    Err(AuthFailureKind::Other)
                }
            };
        }
        AuthCommand::StartTwoFactorRecovery(kind) => {
            // Official `two-factor/recover.tsx:64-90` / `passkeys/recover.tsx`:
            // fetch the recovery envelope for the active challenge's session.
            let mut flow = flow.ok_or(AuthFailureKind::Other)?;
            return match flow.start_two_factor_recovery(client, vendor_kind(kind)).await? {
                LoginStep::SecondFactorRecovery => Ok(Output::Answer(Answer::Challenge(
                    AuthState::TwoFactorRecoveryReady { kind },
                    flow,
                ))),
                // reason: the start only fetches an envelope; any other step would
                // be a protocol violation reported as a terminal failure.
                LoginStep::EmailCode
                | LoginStep::Password
                | LoginStep::SecondFactor { .. }
                | LoginStep::Complete(_) => Err(AuthFailureKind::Other),
            };
        }
        AuthCommand::Logout => {
            return Ok(Output::Answer(Answer::Outcome(AuthOutcome::Unsupported)));
        }
        // reason: the change-password branch above always returns first; this arm only
        // satisfies exhaustiveness without re-running the reset.
        AuthCommand::ChangePassword(_) => return Err(AuthFailureKind::Other),
    };
    let flow = flow.ok_or(AuthFailureKind::Other)?;
    let state = match result {
        None => return Ok(Output::Answer(Answer::Pending(flow))),
        Some(LoginStep::Complete(account)) => return Ok(Output::Commit(account)),
        Some(LoginStep::Password) => AuthState::Password,
        Some(LoginStep::EmailCode) => AuthState::EmailCode,
        Some(LoginStep::SecondFactor { totp, passkey }) => {
            second_factor(totp, passkey, || flow.passkey_url(client, "ente://app/passkeys/finish"))
        }
        // reason: every command that can yield this step returns above; reaching
        // it here is a protocol violation, not a screen.
        Some(LoginStep::SecondFactorRecovery) => return Err(AuthFailureKind::Other),
    };
    Ok(Output::Answer(Answer::Challenge(state, flow)))
}

/// The official post-recovery reset (`web/packages/accounts/pages/change-password.tsx:50-63`,
/// `services/password.worker.ts` at ente `82415ed`): derive the new password KEK, encrypt
/// the unchanged master key with it, enrol a fresh SRP verifier and send
/// `POST /users/srp/update` with the updated key attributes. `logOutOtherDevices` is `false`
/// on the official web path (`rust/bindings/wasm/lib/src/accounts/client.rs:278` at the same
/// rev), so this session and the user's other devices stay signed in.
async fn change_password(client: &AccountsClient, session: FlowState, password: Zeroizing<String>) -> Result<Output> {
    let FlowState::PasswordReset(pending) = session else {
        return Err(AuthFailureKind::Other);
    };
    let session_client = client.with_auth_token(pending.client.token.to_string());
    match ente_accounts::lifecycle::change_password(
        &session_client,
        ChangePasswordParams {
            password,
            master_key: ente_core::crypto::SecretVec::new(pending.client.master_key.as_bytes().to_vec()),
            key_attributes: pending.key_attributes,
            log_out_other_devices: false,
        },
    )
    .await
    {
        Ok(attrs) => Ok(Output::Reset(pending.client, Box::new(attrs))),
        // Official `change-password.tsx:52-59`: insufficient memory shows the dedicated
        // `password_generation_failed` copy; every other failure shows `generic_error` over
        // the same form, so it stays retryable instead of ending the session.
        Err(AccountsError::InsufficientMemory) => Err(AuthFailureKind::InsufficientMemory),
        Err(_) => Err(AuthFailureKind::PasswordChangeFailed),
    }
}

fn vendor_kind(kind: crate::auth::TwoFactorType) -> ente_accounts::models::TwoFactorType {
    match kind {
        crate::auth::TwoFactorType::Totp => ente_accounts::models::TwoFactorType::Totp,
        crate::auth::TwoFactorType::Passkey => ente_accounts::models::TwoFactorType::Passkey,
    }
}

fn second_factor(totp: bool, passkey: bool, url: impl FnOnce() -> ente_accounts::Result<String>) -> AuthState {
    // web/packages/accounts/services/passkey.ts:25 and desktop/src/main/renderer.ts:8
    // (82415edd): a browser handoff failure must not discard the valid challenge.
    AuthState::SecondFactor {
        totp,
        passkey_url: if passkey {
            url().ok().and_then(crate::auth::PasskeyUrl::parse)
        } else {
            None
        },
    }
}
#[cfg(test)]
#[path = "auth_recovery_tests.rs"]
mod recovery_tests;
#[cfg(test)]
#[path = "auth_backend_tests.rs"]
mod tests;
