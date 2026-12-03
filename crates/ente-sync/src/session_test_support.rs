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
    #[cfg(unix)]
    DenyWrites(PathBuf),
    ReplaceFence(PathBuf),
    Panic,
}

impl keyring::credential::CredentialApi for DeleteFailingCredential {
    fn set_secret(&self, secret: &[u8]) -> keyring::Result<()> {
        self.inner.set_secret(secret)?;
        let fault = match &self.after_set {
            AfterSet::None => Ok(()),
            #[cfg(unix)]
            AfterSet::DenyWrites(path) => {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(path, fs::Permissions::from_mode(0o500))
            }
            AfterSet::ReplaceFence(path) => fs::remove_file(path).and_then(|()| fs::create_dir(path)),
            AfterSet::Panic => panic!("injected panic after keyring write"),
        };
        fault.map_err(|e| keyring::Error::PlatformFailure(Box::new(e)))?;
        Ok(())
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

pub(super) fn test_account(user_id: i64) -> ente_accounts::AuthenticatedAccount {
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
