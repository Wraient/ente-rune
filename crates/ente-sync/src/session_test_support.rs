use keyring::credential::CredentialApi;

use super::*;

/// A keyring credential whose deletes always fail, while reads and writes work: the
/// double failure (fallback removal plus rollback) in issue #6.
#[derive(Debug, Default)]
pub(super) struct DeleteFailingCredential {
    pub(super) inner: keyring::mock::MockCredential,
    pub(super) after_set: AfterSet,
}

#[derive(Debug, Default)]
pub(super) enum AfterSet {
    #[default]
    None,
    Panic,
}

impl keyring::credential::CredentialApi for DeleteFailingCredential {
    fn set_secret(&self, secret: &[u8]) -> keyring::Result<()> {
        self.inner.set_secret(secret)?;
        match &self.after_set {
            AfterSet::None => Ok(()),
            AfterSet::Panic => panic!("injected panic after keyring write"),
        }
    }
    fn get_secret(&self) -> keyring::Result<Vec<u8>> {
        self.inner.get_secret()
    }
    fn delete_credential(&self) -> keyring::Result<()> {
        Err(keyring::Error::PlatformFailure("rollback outage".into()))
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// A keyring whose writes fail with a storage/platform error while reads and deletes
/// work, so a save takes the plaintext-fallback path.
#[derive(Debug, Default)]
pub(super) struct WriteFailingCredential {
    pub(super) inner: keyring::mock::MockCredential,
    pub(super) delete_fails: bool,
}

impl WriteFailingCredential {
    /// Seeds the prior account's credential, which a fenced fallback must delete.
    pub(super) fn seed(&self, secret: &[u8]) -> keyring::Result<()> {
        self.inner.set_secret(secret)
    }
}

impl keyring::credential::CredentialApi for WriteFailingCredential {
    fn set_secret(&self, _secret: &[u8]) -> keyring::Result<()> {
        Err(keyring::Error::PlatformFailure(Box::new(std::io::Error::other(
            "write outage",
        ))))
    }
    fn get_secret(&self) -> keyring::Result<Vec<u8>> {
        self.inner.get_secret()
    }
    fn delete_credential(&self) -> keyring::Result<()> {
        if self.delete_fails {
            Err(keyring::Error::PlatformFailure(Box::new(std::io::Error::other(
                "delete outage",
            ))))
        } else {
            self.inner.delete_credential()
        }
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

pub(crate) fn test_account(user_id: i64) -> ente_accounts::AuthenticatedAccount {
    ente_accounts::AuthenticatedAccount {
        user_id,
        key_attributes: ente_accounts::KeyAttributes {
            kek_salt: String::new(),
            encrypted_key: String::new(),
            key_decryption_nonce: String::new(),
            public_key: String::new(),
            encrypted_secret_key: String::new(),
            secret_key_decryption_nonce: String::new(),
            mem_limit: 0,
            ops_limit: 0,
            master_key_encrypted_with_recovery_key: None,
            master_key_decryption_nonce: None,
            recovery_key_encrypted_with_master_key: None,
            recovery_key_decryption_nonce: None,
        },
        secrets: ente_accounts::AccountSecrets {
            token: b"test-token".to_vec(),
            master_key: vec![1; 32],
            secret_key: vec![2; 32],
            public_key: vec![],
        },
        recovery_key: "ab".repeat(32),
    }
}

pub(super) fn delete_failing_vault(dir: &Path, after_set: AfterSet) -> Vault {
    Vault::with_entry(
        Some(keyring::Entry::new_with_credential(Box::new(DeleteFailingCredential {
            after_set,
            ..Default::default()
        }))),
        dir,
        "https://test.invalid",
        true,
    )
}
