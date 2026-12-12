//! Only the attributes needed to open Hidden, stored with the session.
use super::*;
use ente_accounts::KeyAttributes;
use zeroize::Zeroize;

#[derive(Clone, Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
pub(crate) struct PasswordVerifier {
    pub kek_salt: String,
    pub mem_limit: u64,
    pub ops_limit: u32,
    pub encrypted_key: String,
    pub key_decryption_nonce: String,
}

impl From<&KeyAttributes> for PasswordVerifier {
    fn from(attrs: &KeyAttributes) -> Self {
        Self {
            kek_salt: attrs.kek_salt.clone(),
            mem_limit: attrs.mem_limit,
            ops_limit: attrs.ops_limit,
            encrypted_key: attrs.encrypted_key.clone(),
            key_decryption_nonce: attrs.key_decryption_nonce.clone(),
        }
    }
}

impl Vault {
    #[cfg(test)]
    pub fn save(&self, account: &AuthenticatedAccount) -> Result<(Client, CredentialStorage)> {
        self.save_login(account, false)
    }

    pub(crate) fn save_login(
        &self,
        account: &AuthenticatedAccount,
        password_reset: bool,
    ) -> Result<(Client, CredentialStorage)> {
        let (epoch, generation) = self.reserve_generation()?;
        let saved = SavedSession {
            origin: self.origin.clone(),
            user_id: account.user_id,
            token: b64::encode_url_safe(&account.secrets.token),
            master_key: account.secrets.master_key.clone(),
            secret_key: account.secrets.secret_key.clone(),
            recovery_key: ente_accounts::auth::recovery_key_from_mnemonic_or_hex(&account.recovery_key)?.to_vec(),
            // Recovery authenticates without the password being replaced.
            verifier: (!password_reset).then(|| PasswordVerifier::from(&account.key_attributes)),
            generation,
            epoch: Some(epoch),
        };
        let text = Zeroizing::new(serde_json::to_string(&saved)?);
        // Build before committing: invalid keys or client setup must not report a
        // failed login after its credentials have become resumable.
        let client = saved.to_session()?;
        let storage = self.store(&text)?;
        Ok((client, storage))
    }

    // web/packages/accounts/services/password.ts:23-27 (82415edd) replaces saved
    // attributes after reset. Update only the matching credential, in place.
    pub(crate) fn finish_reset(&self, client: &Client, attrs: &KeyAttributes) -> Result<()> {
        let verifier = PasswordVerifier::from(attrs);
        if client.verifier.set(verifier.clone()).is_err() {
            bail!("unexpected password reset outside recovery");
        }
        // Retry only local storage. The server already changed the password.
        self.persist_reset(client, &verifier)
            .or_else(|_| self.persist_reset(client, &verifier))
    }

    fn persist_reset(&self, client: &Client, verifier: &PasswordVerifier) -> Result<()> {
        if self.signed_out() {
            return Ok(()); // A memory-only login leaves the fence in place.
        }
        let (keyring, fallback) = self.read_both()?;
        let matches = |s: &SavedSession| {
            s.origin == self.origin && s.user_id == client.user_id && s.token == client.token.as_ref()
        };
        if let Some(mut saved) = keyring.filter(matches) {
            saved.verifier = Some(verifier.clone());
            let text = Zeroizing::new(serde_json::to_string(&saved)?);
            self.entry
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("missing keyring"))?
                .set_password(&text)
                .map_err(|_| anyhow::anyhow!("keyring session could not be updated"))?;
        } else if let Some(mut saved) = fallback.filter(matches) {
            saved.verifier = Some(verifier.clone());
            durable_write(&self.fallback, &Zeroizing::new(serde_json::to_vec(&saved)?))?;
        } else {
            bail!("recovery session unavailable");
        }
        Ok(())
    }
}

#[test]
fn reset_retries_a_transient_keyring_outage_without_repeating_the_server_change() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let entry = keyring::Entry::new_with_credential(Box::new(keyring::mock::MockCredential::default()));
    let vault = Vault::with_entry(Some(entry), dir.path(), "https://test.invalid", false);
    let account = crate::test_support::test_account(7);
    let (client, _) = vault.save_login(&account, true)?;
    vault
        .entry
        .as_ref()
        .unwrap()
        .get_credential()
        .downcast_ref::<keyring::mock::MockCredential>()
        .unwrap()
        .set_error(keyring::Error::PlatformFailure("outage".into()));
    vault.finish_reset(&client, &account.key_attributes)?;
    assert!(vault.load()?.unwrap().verifier.get().is_some());
    Ok(())
}
