use ente_core::{
    b64,
    crypto::{Key, Nonce, SecretKey, SecretVec, sealed, secretbox},
};

use crate::{
    AccountSecrets, AccountsClient, AuthenticatedAccount, Error, Result,
    auth::{self, KeyAttributes, SrpAttributes, derive_kek, get_recovery_key, payload},
    models::{AuthResponse, TwoFactorRecoveryResponse, TwoFactorType},
    security,
};

pub enum LoginStep {
    EmailCode,
    Password,
    SecondFactor {
        totp: bool,
        passkey: bool,
    },
    /// `GET /users/two-factor/recover` answered for the active challenge; the
    /// recovery key leg submits into the same flow
    /// (`web/packages/accounts/pages/two-factor/recover.tsx:64-141`).
    SecondFactorRecovery,
    Complete(Box<AuthenticatedAccount>),
}

enum State {
    EmailCode,
    Password(Option<AuthResponse>),
    SecondFactor {
        response: AuthResponse,
        kek: Option<SecretVec>,
    },
    /// Second-factor recovery: the envelope from `GET /users/two-factor/recover`
    /// plus the original challenge, kept until the key leg. The challenge stays
    /// valid while recovering, so `Go back` can still complete it.
    SecondFactorRecovery {
        response: AuthResponse,
        kind: TwoFactorType,
        session_id: String,
        recovery: TwoFactorRecoveryResponse,
        kek: Option<SecretVec>,
    },
    Complete,
}

pub struct LoginFlow {
    email: String,
    attributes: Option<SrpAttributes>,
    state: State,
}

impl LoginFlow {
    /// Owned transactional snapshot: a cancelled attempt cannot mutate the live flow.
    /// The KEK copy stays in SecretVec (zeroized on drop); snapshots expose no Debug.
    pub fn snapshot(&self) -> Self {
        let state = match &self.state {
            State::EmailCode => State::EmailCode,
            State::Password(response) => State::Password(response.clone()),
            State::SecondFactor { response, kek } => State::SecondFactor {
                response: response.clone(),
                kek: kek.as_ref().map(|key| SecretVec::new(key.to_vec())),
            },
            State::SecondFactorRecovery {
                response,
                kind,
                session_id,
                recovery,
                kek,
            } => State::SecondFactorRecovery {
                response: response.clone(),
                kind: *kind,
                session_id: session_id.clone(),
                recovery: recovery.clone(),
                kek: kek.as_ref().map(|key| SecretVec::new(key.to_vec())),
            },
            State::Complete => State::Complete,
        };
        Self {
            email: self.email.clone(),
            attributes: self.attributes.clone(),
            state,
        }
    }

    /// Whether this flow holds the auth response account recovery decrypts
    /// against (`web/packages/accounts/pages/recover.tsx:34-58` at ente
    /// `82415ed`: without `encryptedToken`/`token` the page sends the login
    /// OTT first).
    pub fn has_auth_response(&self) -> bool {
        matches!(self.state, State::Password(Some(_)))
    }

    /// Send the login OTT and move the SRP path into `EmailCode`
    /// (`recover.tsx:42-47`): the password form holds no auth response yet, so
    /// recovery verifies the email (and any second factor) first. Mirrors the
    /// `EmailCode` branch of `start` below: exactly one OTT send.
    pub async fn send_recovery_ott(&mut self, client: &AccountsClient) -> Result<LoginStep> {
        let State::Password(None) = &self.state else {
            return Err(Error::InvalidInput("Account recovery already began".into()));
        };
        client.send_otp(&self.email, "login", false).await?;
        self.state = State::EmailCode;
        Ok(LoginStep::EmailCode)
    }

    /// Complete account recovery with the 24-word or hex recovery key
    /// (`recover.tsx:60-78`, `recover_account` in this module). Only the
    /// password state holding a verified response proceeds; an active second
    /// factor rejects the recovery (`finish_unlock` in this module), and an
    /// empty-handed flow cannot decrypt.
    pub fn recover_with_key(&mut self, recovery_key: &str) -> Result<LoginStep> {
        let State::Password(Some(response)) = &self.state else {
            return Err(Error::InvalidInput("Account recovery is not expected".into()));
        };
        let account = recover_account(response, recovery_key)?;
        self.state = State::Complete;
        Ok(LoginStep::Complete(Box::new(account)))
    }

    pub async fn start(client: &AccountsClient, email: String) -> Result<(Self, LoginStep)> {
        let (flow, step) = Self::prepare(client, email).await?;
        if matches!(step, LoginStep::EmailCode) {
            flow.resend_code(client).await?;
        }
        Ok((flow, step))
    }

    pub async fn prepare(client: &AccountsClient, email: String) -> Result<(Self, LoginStep)> {
        let attributes = match client.get_srp_attributes(&email).await {
            Ok(attributes) => Some(attributes),
            Err(Error::SrpNotConfigured) => None,
            Err(error) => return Err(error),
        };
        let (state, step) = if attributes.as_ref().is_none_or(|a| a.is_email_mfa_enabled) {
            (State::EmailCode, LoginStep::EmailCode)
        } else {
            (State::Password(None), LoginStep::Password)
        };
        Ok((
            Self {
                email,
                attributes,
                state,
            },
            step,
        ))
    }

    pub async fn submit_password(&mut self, client: &AccountsClient, password: &str) -> Result<LoginStep> {
        let State::Password(response) = &self.state else {
            return Err(Error::InvalidInput("Password is not expected".into()));
        };
        if let Some(response) = response {
            let kek = password_kek(response, password)?;
            let account = unlock(response, &kek)?;
            if self.attributes.is_none() {
                let client = client.with_auth_token(b64::encode_url_safe(&account.secrets.token));
                if let Err(error) = security::setup_srp_with_kek(&client.api, &kek).await {
                    log::warn!("Could not set up SRP: {error}");
                }
            }
            self.state = State::Complete;
            Ok(LoginStep::Complete(Box::new(account)))
        } else {
            let attributes = self.attributes.as_ref().ok_or(Error::MissingField("SRP attributes"))?;
            let (response, kek) = client.login_with_srp(password, attributes).await?;
            self.advance(response, Some(kek))
        }
    }

    pub async fn submit_code(&mut self, client: &AccountsClient, code: &str) -> Result<LoginStep> {
        let (response, kek) = match &self.state {
            State::EmailCode => (client.verify_email(&self.email, code, None).await?, None),
            State::SecondFactor { response, kek } | State::SecondFactorRecovery { response, kek, .. } => {
                let id = response
                    .get_two_factor_session_id()
                    .ok_or_else(|| Error::InvalidInput("Authenticator code is not expected".into()))?;
                let verified = client.verify_totp(id, code).await?;
                (verified, kek.as_ref().map(|key| SecretVec::new(key.to_vec())))
            }
            _ => {
                return Err(Error::InvalidInput("Verification code is not expected".into()));
            }
        };
        self.advance(response, kek)
    }

    pub async fn resend_code(&self, client: &AccountsClient) -> Result<()> {
        if !matches!(self.state, State::EmailCode) {
            return Err(Error::InvalidInput("Email code is not expected".into()));
        }
        client.send_otp(&self.email, "login", false).await
    }

    pub fn passkey_url(&self, client: &AccountsClient, redirect: &str) -> Result<String> {
        let response = self.passkey_response()?;
        Ok(build_passkey_verification_url(
            response
                .accounts_url
                .as_deref()
                .ok_or(Error::MissingField("accountsUrl"))?,
            response
                .passkey_session_id
                .as_deref()
                .ok_or(Error::MissingField("passkeySessionID"))?,
            client.client_package(),
            redirect,
            None,
        ))
    }

    pub async fn poll_passkey(&mut self, client: &AccountsClient) -> Result<Option<LoginStep>> {
        let response = self.passkey_response()?;
        let id = response
            .passkey_session_id
            .as_deref()
            .ok_or(Error::MissingField("passkeySessionID"))?;
        let Some(verified) = client.check_passkey_status(id).await? else {
            return Ok(None);
        };
        let kek = match &self.state {
            State::SecondFactor { kek, .. } | State::SecondFactorRecovery { kek, .. } => {
                kek.as_ref().map(|key| SecretVec::new(key.to_vec()))
            }
            _ => None,
        };
        self.advance(verified, kek).map(Some)
    }

    fn passkey_response(&self) -> Result<&AuthResponse> {
        match &self.state {
            State::SecondFactor { response, .. } | State::SecondFactorRecovery { response, .. }
                if response.is_passkey_required() =>
            {
                Ok(response)
            }
            _ => Err(Error::InvalidInput("Passkey is not expected".into())),
        }
    }

    /// Whether the flow holds the envelope from `GET /users/two-factor/recover`
    /// (`two-factor/recover.tsx:64-90`), so the next `Recovery` submits the key leg.
    pub fn two_factor_recovery_pending(&self) -> bool {
        matches!(self.state, State::SecondFactorRecovery { .. })
    }

    /// Fetch the recovery envelope for the active second-factor challenge
    /// (`web/packages/accounts/pages/two-factor/recover.tsx:64-90`,
    /// `passkeys/recover.tsx:1-5`). The flow keeps the challenge session and
    /// any KEK it already held, so the key leg finishes without re-authenticating.
    pub async fn start_two_factor_recovery(
        &mut self,
        client: &AccountsClient,
        kind: TwoFactorType,
    ) -> Result<LoginStep> {
        let (response, kek) = match &self.state {
            State::SecondFactor { response, kek } => (response, kek),
            // `Go back` leaves the challenge usable; starting recovery again
            // reuses that same challenge (`recover.tsx` `router.back`).
            State::SecondFactorRecovery { response, kek, .. } => (response, kek),
            _ => return Err(Error::InvalidInput("Second factor recovery is not expected".into())),
        };
        let session_id = match kind {
            TwoFactorType::Totp => response.get_two_factor_session_id().cloned(),
            TwoFactorType::Passkey => response.passkey_session_id.clone().filter(|id| !id.is_empty()),
        };
        let session_id = session_id.ok_or_else(|| Error::InvalidInput("Second factor session is not held".into()))?;
        let recovery = client.get_two_factor_recovery(&session_id, kind).await?;
        let kek = kek.as_ref().map(|key| SecretVec::new(key.to_vec()));
        self.state = State::SecondFactorRecovery {
            response: response.clone(),
            kind,
            session_id,
            recovery,
            kek,
        };
        Ok(LoginStep::SecondFactorRecovery)
    }

    /// Decrypt the held envelope with the recovery key, remove the factor and
    /// continue like a verified code: the SRP path unlocks with its KEK, the
    /// email-OTT path stores the returned response for the password step
    /// (`two-factor/recover.tsx:103-124` routes to `/credentials`).
    pub async fn finish_two_factor_recovery(
        &mut self,
        client: &AccountsClient,
        recovery_key: &str,
    ) -> Result<LoginStep> {
        let State::SecondFactorRecovery {
            kind,
            session_id,
            recovery,
            kek,
            ..
        } = &self.state
        else {
            return Err(Error::InvalidInput("Second factor recovery is not expected".into()));
        };
        let verified = crate::lifecycle::recover_two_factor(client, *kind, session_id, recovery, recovery_key).await?;
        let kek = kek.as_ref().map(|key| SecretVec::new(key.to_vec()));
        self.advance(verified.into(), kek)
    }

    fn advance(&mut self, response: AuthResponse, kek: Option<SecretVec>) -> Result<LoginStep> {
        let totp = response.is_mfa_required();
        let passkey = response.is_passkey_required();
        if totp || passkey {
            self.state = State::SecondFactor { response, kek };
            return Ok(LoginStep::SecondFactor { totp, passkey });
        }
        if let Some(kek) = kek {
            let account = unlock(&response, &kek)?;
            self.state = State::Complete;
            Ok(LoginStep::Complete(Box::new(account)))
        } else {
            self.state = State::Password(Some(response));
            Ok(LoginStep::Password)
        }
    }
}

pub fn build_passkey_verification_url(
    accounts_url: &str,
    passkey_session_id: &str,
    client_package: &str,
    redirect: &str,
    recover: Option<&str>,
) -> String {
    let mut params = vec![
        ("clientPackage", client_package),
        ("passkeySessionID", passkey_session_id),
        ("redirect", redirect),
    ];
    if let Some(recover) = recover {
        params.push(("recover", recover));
    }

    let query = params
        .into_iter()
        .map(|(key, value)| format!("{key}={}", urlencoding::encode(value)))
        .collect::<Vec<_>>()
        .join("&");

    format!("{accounts_url}/passkeys/verify?{query}")
}

pub fn unlock_with_password(auth_response: &AuthResponse, password: &str) -> Result<AuthenticatedAccount> {
    unlock(auth_response, &password_kek(auth_response, password)?)
}

pub fn unlock(auth_response: &AuthResponse, kek: &[u8]) -> Result<AuthenticatedAccount> {
    let key_attributes = auth_response
        .key_attributes
        .as_ref()
        .ok_or(Error::MissingKeyAttributes)?;
    let (master_key, secret_key) = auth::decrypt_keys_only(kek, key_attributes)?;
    finish_unlock(auth_response, key_attributes, master_key, secret_key)
}

pub fn recover_account(auth_response: &AuthResponse, recovery_key: &str) -> Result<AuthenticatedAccount> {
    let attributes = auth_response
        .key_attributes
        .as_ref()
        .ok_or(Error::MissingKeyAttributes)?;
    let recovery_key = auth::recovery_key_from_mnemonic_or_hex(recovery_key)?;
    let encrypted = attributes
        .master_key_encrypted_with_recovery_key
        .as_ref()
        .ok_or(Error::MissingField("master_key_encrypted_with_recovery_key"))?;
    let nonce = attributes
        .master_key_decryption_nonce
        .as_ref()
        .ok_or(Error::MissingField("master_key_decryption_nonce"))?;
    let master_key = SecretVec::new(
        secretbox::decrypt(
            &b64::decode(encrypted)?,
            &Nonce::try_from_slice(&b64::decode(nonce)?)?,
            &Key::try_from_slice(&recovery_key)?,
        )
        .map_err(|_| Error::IncorrectRecoveryKey)?,
    );
    unlock_with_master_key(auth_response, &master_key)
}

pub fn unlock_with_master_key(auth_response: &AuthResponse, master_key: &[u8]) -> Result<AuthenticatedAccount> {
    let key_attributes = auth_response
        .key_attributes
        .as_ref()
        .ok_or(Error::MissingKeyAttributes)?;
    let master_key = Key::try_from_slice(master_key)?;
    let secret_key = auth::decrypt_secret_key(&master_key, key_attributes)?;
    finish_unlock(auth_response, key_attributes, master_key, secret_key)
}

fn finish_unlock(
    auth_response: &AuthResponse,
    key_attributes: &KeyAttributes,
    master_key: Key,
    secret_key: SecretKey,
) -> Result<AuthenticatedAccount> {
    if auth_response.is_mfa_required() || auth_response.is_passkey_required() {
        return Err(Error::InvalidInput("Second factor verification is required".into()));
    }
    let token = if let Some(encrypted_token) = &auth_response.encrypted_token {
        let token = SecretVec::new(
            sealed::open(&b64::decode(encrypted_token)?, &secret_key.public_key(), &secret_key)
                .map_err(|_| Error::InvalidKeyAttributes)?,
        );
        payload::validate_auth_token(&token)?;
        token
    } else if let Some(token) = &auth_response.token {
        decode_plain_token(token)?
    } else {
        return Err(Error::Protocol("No token in response".into()));
    };
    let public_key = b64::decode(&key_attributes.public_key)?;
    let recovery_key = get_recovery_key(&master_key, key_attributes)?;
    Ok(AuthenticatedAccount {
        user_id: auth_response.id,
        key_attributes: key_attributes.clone(),
        secrets: AccountSecrets {
            token: token.into_vec(),
            master_key: master_key.as_bytes().to_vec(),
            secret_key: secret_key.as_bytes().to_vec(),
            public_key,
        },
        recovery_key,
    })
}

fn password_kek(auth_response: &AuthResponse, password: &str) -> Result<SecretVec> {
    let attributes = auth_response
        .key_attributes
        .as_ref()
        .ok_or(Error::MissingKeyAttributes)?;
    derive_kek(
        password,
        &attributes.kek_salt,
        attributes.mem_limit,
        attributes.ops_limit,
    )
}

fn decode_plain_token(token: &str) -> Result<SecretVec> {
    let bytes = b64::decode_url_safe(token)
        .or_else(|_| b64::decode(token))
        .map_err(|e| Error::Decode(format!("token: {e}")))?;
    Ok(SecretVec::new(bytes))
}

#[cfg(test)]
mod tests;
