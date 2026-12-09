//! Upload command plumbing for the engine runner: lazy pump construction from
//! the signed-in session (rebuilt when the user changes), command dispatch,
//! worker-answer draining, and shutdown. The pump itself lives in
//! [`crate::upload_pump`]; this module only wires it into the engine loop.
use super::*;
use crate::UploadCommand;
use crate::session::Client;
use crate::upload_pump::UploadPump;
use ente_core::crypto::{Key, SecretString};
use std::ops::Deref;

impl Runner {
    pub(super) fn upload_command(&mut self, command: UploadCommand) {
        if !self.ensure_upload_pump() {
            // Signed out (or the pump could not be built): answer terminally,
            // exactly as the unwired stub did.
            self.events
                .push(Event::Upload(crate::upload::not_wired_reply(&command)));
            return;
        }
        let mut replies = Vec::new();
        if let Some(pump) = self.upload.as_mut() {
            pump.handle_command(command, &mut replies);
        }
        for reply in replies {
            self.events.push(Event::Upload(reply));
        }
    }

    pub(super) fn drain_upload(&mut self) {
        let Some(pump) = self.upload.as_mut() else {
            return;
        };
        let mut replies = Vec::new();
        pump.drain(&mut replies);
        for reply in replies {
            self.events.push(Event::Upload(reply));
        }
    }

    pub(super) fn shutdown_upload(&mut self) {
        if let Some(mut pump) = self.upload.take() {
            let mut replies = Vec::new();
            pump.shutdown(&mut replies);
            for reply in replies {
                self.events.push(Event::Upload(reply));
            }
        }
    }

    /// Builds the pump for the signed-in user, rebuilding when the user changed
    /// (the old pump's transport token and journal belong to the old session).
    fn ensure_upload_pump(&mut self) -> bool {
        let Some(client) = self.scheduler.session().cloned() else {
            return false;
        };
        if self
            .upload
            .as_ref()
            .is_some_and(|pump| pump.user_id() == client.user_id)
        {
            return true;
        }
        self.shutdown_upload();
        let token = SecretString::new(client.token.deref().to_owned());
        let store = self.store.clone();
        let resolver_client = client.clone();
        let notify = self.upload_notify.clone();
        let waker: Arc<dyn Fn() + Send + Sync> = Arc::new(move || notify.notify_one());
        let pump = UploadPump::new(
            crate::PumpConfig {
                user_id: client.user_id,
                endpoint: self.config.endpoint.clone(),
                token,
                journal_path: self.config.data_dir.join("upload-journal.jsonl"),
                spool_dir: self.config.data_dir.join("upload-spool"),
                replica: Some(store.clone()),
                resolver: Arc::new(move |collection_id| {
                    resolve_collection_key(&store, &resolver_client, collection_id)
                }),
                master_key: Some(Key::from_bytes(*client.master_key.as_bytes())),
            },
            waker,
        );
        match pump {
            Ok(pump) => {
                self.upload = Some(pump);
                true
            }
            Err(_) => false,
        }
    }
}

/// The decrypted collection key from the replica: the stored encrypted remote
/// record opened under the session (`ente_photos::collections::decrypt`).
fn resolve_collection_key(store: &Arc<Mutex<Store>>, client: &Arc<Client>, collection_id: i64) -> Option<Key> {
    let remote_json = lock(store)
        .collections()
        .ok()?
        .into_iter()
        .find(|collection| collection.id == collection_id)?
        .remote_json;
    let remote: ente_photos::collections::RemoteCollection = serde_json::from_str(&remote_json).ok()?;
    ente_photos::collections::decrypt(&remote, client)
        .ok()
        .map(|(key, _documents)| key)
}
