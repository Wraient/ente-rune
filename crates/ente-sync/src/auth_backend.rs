//! Vendored login protocol, executed on an owned snapshot of the surviving challenge.
use crate::{
    AuthCommand, AuthFailureKind, AuthOutcome,
    auth::AuthState,
    auth_execution::{Answer, FlowState},
};
use ente_accounts::{
    AccountsClient, AuthenticatedAccount, Error as AccountsError,
    login::{LoginFlow, LoginStep},
};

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
    let mut flow = match session {
        FlowState::Empty => None,
        FlowState::Ready(f) => Some(f),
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
        AuthCommand::StartAccountRecovery
        | AuthCommand::StartTwoFactorRecovery
        | AuthCommand::Recovery(_)
        | AuthCommand::Logout => {
            return Ok(Output::Answer(Answer::Outcome(AuthOutcome::Unsupported)));
        }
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
    };
    Ok(Output::Answer(Answer::Challenge(state, flow)))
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
#[path = "auth_backend_tests.rs"]
mod tests;
