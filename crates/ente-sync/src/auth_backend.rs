//! Vendored login protocol, executed on an owned snapshot of the surviving challenge.
use crate::{
    AuthCommand, AuthOutcome,
    auth::AuthState,
    auth_execution::{Answer, FlowState},
};
use anyhow::{Result, anyhow};
use ente_accounts::{
    AccountsClient, AuthenticatedAccount,
    login::{LoginFlow, LoginStep},
};

pub(crate) enum Output {
    Answer(Answer),
    Commit(Box<AuthenticatedAccount>),
}

pub(crate) async fn execute(client: &AccountsClient, session: FlowState, command: AuthCommand) -> Result<Output> {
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
                .ok_or_else(|| anyhow!("login required"))?
                .submit_password(client, &password)
                .await?,
        ),
        AuthCommand::Code(code) => Some(
            flow.as_mut()
                .ok_or_else(|| anyhow!("login required"))?
                .submit_code(client, &code)
                .await?,
        ),
        AuthCommand::PollPasskey | AuthCommand::PasskeyDeepLink(_) => {
            // Official web/packages/accounts/components/LoginComponents.tsx:119-134
            // (82415edd): manual check queries the active challenge; URL payloads are untrusted.
            flow.as_mut()
                .ok_or_else(|| anyhow!("login required"))?
                .poll_passkey(client)
                .await?
        }
        AuthCommand::Resend => {
            flow.as_ref()
                .ok_or_else(|| anyhow!("login required"))?
                .resend_code(client)
                .await?;
            return Ok(Output::Answer(Answer::Resent));
        }
        AuthCommand::StartAccountRecovery
        | AuthCommand::StartTwoFactorRecovery
        | AuthCommand::Recovery(_)
        | AuthCommand::Logout => {
            return Ok(Output::Answer(Answer::Outcome(AuthOutcome::Unsupported)));
        }
    };
    let flow = flow.ok_or_else(|| anyhow!("login required"))?;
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
        passkey_url: if passkey { url().ok() } else { None },
    }
}
#[cfg(test)]
mod tests {
    #[test]
    fn unavailable_browser_url_preserves_successful_second_factor_challenge() {
        assert_eq!(
            super::second_factor(true, true, || Err(ente_accounts::Error::MissingField("accountsUrl"))),
            crate::auth::AuthState::SecondFactor {
                totp: true,
                passkey_url: None
            }
        );
    }
}
