//! Account commands: password verification for re-authentication gates
//! (`docs/design/hidden.md`). One terminal [`crate::Event::PasswordVerified`]
//! per request, echoing the attempt. Move-only secret; manual `Debug`
//! never prints it (the `AuthCommand::Password` pattern).

use std::sync::Arc;
use zeroize::Zeroizing;

use crate::{Events, session::Client};

/// One account-settings request.
pub enum AccountRequest {
    /// Verify `password`: fetch `GET /users/session-validity/v2`
    /// (`keyAttributes`), derive the KEK (argon2id over `kekSalt`, stored
    /// limits), secretbox-decrypt `encryptedKey` — official
    /// `verifyMasterPassword` (`verify-master-password.ts:36-48,80-98` at
    /// `82415edd`); `ok` is exactly "decrypts". H1 implements this; the
    /// stub answers `ok: false` until then.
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

/// Dispatches one account request to its single terminal answer.
pub(crate) fn handle(_session: Option<Arc<Client>>, events: &Events, request: &AccountRequest) {
    match request {
        AccountRequest::VerifyPassword { attempt, .. } => {
            events.push(crate::Event::PasswordVerified {
                attempt: *attempt,
                ok: false,
            });
        }
    }
}
