//! Account commands: password verification for re-authentication gates
//! (`docs/design/hidden.md`). One terminal [`crate::Event::PasswordVerified`]
//! per request, echoing the attempt. Move-only secret; manual `Debug`
//! never prints it (the `AuthCommand::Password` pattern).

use std::sync::Arc;
use zeroize::Zeroizing;

use ente_accounts::auth::derive_kek;
use ente_core::{
    b64,
    crypto::{Key, Nonce, secretbox},
};

use crate::{
    Events,
    session::{Client, PasswordVerifier, Vault},
};

/// One account-settings request.
pub enum AccountRequest {
    /// Verify locally, fetching missing attributes once for older sessions.
    VerifyPassword { attempt: u64, password: Zeroizing<String> },
}

impl std::fmt::Debug for AccountRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::VerifyPassword { attempt, .. } => f
                .debug_struct("VerifyPassword")
                .field("attempt", attempt)
                .field("password", &"[REDACTED]")
                .finish(),
        }
    }
}

/// Dispatches one account request to its single terminal answer. Every
/// failure (signed out, missing attributes, derivation, decrypt) answers `ok: false`:
/// the gate stays locked and the dialog can retry. The password is never
/// logged and no error text leaves this module.
pub(crate) async fn handle(session: Option<Arc<Client>>, vault: &Arc<Vault>, events: &Events, request: AccountRequest) {
    let AccountRequest::VerifyPassword { attempt, password } = request;
    let ok = verify(session, vault, password).await;
    events.push(crate::Event::PasswordVerified { attempt, ok });
}

async fn verify(session: Option<Arc<Client>>, vault: &Arc<Vault>, password: Zeroizing<String>) -> bool {
    let Some(session) = session else {
        return false;
    };
    // web/apps/photos/src/components/AuthenticateUser.tsx:35-58,71-77 (82415edd)
    // uses saved attributes independently of session validity.
    if let Some(attributes) = session.verifier.get().cloned() {
        return tokio::task::spawn_blocking(move || decrypts(&password, &attributes, &session.master_key))
            .await
            .unwrap_or(false);
    }

    // Sessions saved before local verification have no attributes. Keep the
    // old authenticated lookup until the first successful unlock.
    let Ok(attributes) = fetch_verifier(&session).await else {
        return false;
    };
    let vault = vault.clone();
    tokio::task::spawn_blocking(move || {
        if !decrypts(&password, &attributes, &session.master_key) {
            return false;
        }
        if vault.cache_verifier(&session, &attributes).is_err() {
            log::warn!("could not persist the Hidden password verifier");
        }
        true
    })
    .await
    .unwrap_or(false)
}

async fn fetch_verifier(session: &Client) -> anyhow::Result<PasswordVerifier> {
    let validity: ente_accounts::models::SessionValidityResponse = session
        .api
        .get("/users/session-validity/v2")
        .send()
        .await?
        .error_for_code()
        .await?
        .json()
        .await?;
    validity
        .key_attributes
        .as_ref()
        .map(PasswordVerifier::from)
        .ok_or_else(|| anyhow::anyhow!("missing key attributes"))
}

/// `ok` means the decrypted key matches this session: derive the KEK (argon2id over
/// `kekSalt` at the stored limits, login's `derive_kek`), then
/// secretbox-decrypt `encryptedKey` — official `verifyMasterPassword`
/// (`web/packages/accounts/services/verify-master-password.ts:36-48,80-93` at `82415edd`).
fn decrypts(password: &str, attributes: &PasswordVerifier, expected: &Key) -> bool {
    let Ok(kek) = derive_kek(
        password,
        &attributes.kek_salt,
        attributes.mem_limit,
        attributes.ops_limit,
    ) else {
        return false;
    };
    let Ok(encrypted) = b64::decode(&attributes.encrypted_key) else {
        return false;
    };
    let Ok(nonce) = b64::decode(&attributes.key_decryption_nonce) else {
        return false;
    };
    let Ok(kek_key) = Key::try_from_slice(&kek) else {
        return false;
    };
    let Ok(nonce) = Nonce::try_from_slice(&nonce) else {
        return false;
    };
    match secretbox::decrypt(&encrypted, &nonce, &kek_key) {
        Ok(master_key) => Key::try_from_slice(&Zeroizing::new(master_key)).is_ok_and(|key| &key == expected),
        Err(_) => false,
    }
}

#[cfg(test)]
#[path = "account_tests.rs"]
mod tests;
