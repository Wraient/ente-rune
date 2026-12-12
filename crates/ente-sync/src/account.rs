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
    session::{Client, PasswordVerifier},
};

/// One account-settings request.
pub enum AccountRequest {
    /// Verify locally with the key attributes saved for this session.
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
pub(crate) async fn handle(session: Option<Arc<Client>>, events: &Events, request: AccountRequest) {
    let AccountRequest::VerifyPassword { attempt, password } = request;
    let ok = verify(session, password).await;
    events.push(crate::Event::PasswordVerified { attempt, ok });
}

async fn verify(session: Option<Arc<Client>>, password: Zeroizing<String>) -> bool {
    let Some(session) = session else {
        return false;
    };
    // web/apps/photos/src/components/AuthenticateUser.tsx:35-58,71-77 (82415edd)
    // uses saved attributes independently of session validity.
    let Some(attributes) = session.verifier.get().cloned() else {
        return false;
    };
    // Argon2 derivation is seconds of CPU: off the engine loop, as login does.
    tokio::task::spawn_blocking(move || decrypts(&password, &attributes))
        .await
        .unwrap_or(false)
}

/// `ok` is exactly "the stored key decrypts": derive the KEK (argon2id over
/// `kekSalt` at the stored limits, login's `derive_kek`), then
/// secretbox-decrypt `encryptedKey` — official `verifyMasterPassword`
/// (`web/packages/accounts/services/verify-master-password.ts:36-48,80-93` at `82415edd`).
fn decrypts(password: &str, attributes: &PasswordVerifier) -> bool {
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
        Ok(master_key) => Zeroizing::new(master_key).len() == Key::BYTES,
        Err(_) => false,
    }
}

#[cfg(test)]
#[path = "account_tests.rs"]
mod tests;
