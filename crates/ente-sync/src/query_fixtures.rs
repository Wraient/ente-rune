//! Shared encrypted-envelope fixture world for the query tests. Synthetic, not a service.
use super::*;
use crate::session::Client;
use ente_core::{
    Session, b64,
    crypto::{Key, SecretKey, blob, sealed, secretbox},
    http::{Api, ApiConfig, Http},
};
use serde_json::{Value, json};

pub(crate) const ORIGIN: &str = "https://test.invalid";

pub(crate) struct World {
    pub store: std::sync::Arc<Mutex<Store>>,
    pub master: Key,
    secret: SecretKey,
    user: i64,
    collection_keys: std::collections::HashMap<i64, Key>,
    pub collection_json: std::collections::HashMap<i64, String>,
    pub file_json: std::collections::HashMap<i64, String>,
    cursor: i64,
}

pub(crate) fn sealed(value: &Value, key: &Key) -> anyhow::Result<Value> {
    let blob = blob::encrypt(serde_json::to_string(value)?.as_bytes(), key)?;
    Ok(json!({
        "data": b64::encode(&blob.encrypted_data),
        "header": b64::encode(blob.decryption_header.as_bytes()),
    }))
}

// reason: one parameter per envelope field keeps the fixture readable; it is test-only.
#[expect(clippy::too_many_arguments)]
fn collection_json(
    id: i64,
    owner: i64,
    name: &str,
    kind: &str,
    key: &Key,
    master: &Key,
    secret: &SecretKey,
    owner_is_self: bool,
    public: Option<&Value>,
) -> anyhow::Result<ente_collections::client::Collection> {
    let (encrypted_key, nonce) = if owner_is_self {
        let sealed_key = secretbox::encrypt(key.as_bytes(), master);
        (
            b64::encode(&sealed_key.encrypted_data),
            Some(b64::encode(sealed_key.nonce.as_bytes())),
        )
    } else {
        (b64::encode(&sealed::seal(key.as_bytes(), &secret.public_key())?), None)
    };
    let mut value = json!({
        "id": id,
        "owner": {"id": owner},
        "encryptedKey": encrypted_key,
        "keyDecryptionNonce": nonce,
        "name": name,
        "type": kind,
        "updationTime": 1,
    });
    if let Some(public) = public {
        value["pubMagicMetadata"] = sealed(public, key)?;
    }
    Ok(serde_json::from_value(value)?)
}

// reason: one parameter per envelope field keeps the fixture readable; it is test-only.
#[expect(clippy::too_many_arguments)]
fn file_json(
    id: i64,
    collection_id: i64,
    owner: i64,
    file_key: &Key,
    collection_key: &Key,
    metadata: &Value,
    public: Option<&Value>,
    size: Option<u64>,
) -> anyhow::Result<ente_collections::client::File> {
    let sealed_key = secretbox::encrypt(file_key.as_bytes(), collection_key);
    let blob = blob::encrypt(serde_json::to_string(metadata)?.as_bytes(), file_key)?;
    let header = b64::encode(blob.decryption_header.as_bytes());
    let mut value = json!({
        "id": id,
        "ownerID": owner,
        "collectionID": collection_id,
        "encryptedKey": b64::encode(&sealed_key.encrypted_data),
        "keyDecryptionNonce": b64::encode(sealed_key.nonce.as_bytes()),
        "file": {"decryptionHeader": header.clone()},
        "metadata": {"decryptionHeader": header, "encryptedData": b64::encode(&blob.encrypted_data)},
        "isDeleted": false,
        "updationTime": 1,
    });
    if let Some(public) = public {
        value["pubMagicMetadata"] = sealed(public, file_key)?;
    }
    if let Some(size) = size {
        value["info"] = json!({"fileSize": size});
    }
    Ok(serde_json::from_value(value)?)
}

impl World {
    pub(crate) fn new() -> anyhow::Result<Self> {
        Ok(Self {
            store: std::sync::Arc::new(Mutex::new(Store::memory()?)),
            master: Key::generate(),
            secret: SecretKey::generate(),
            user: 7,
            collection_keys: std::collections::HashMap::new(),
            collection_json: std::collections::HashMap::new(),
            file_json: std::collections::HashMap::new(),
            cursor: 1,
        })
    }

    pub(crate) fn tick(&mut self) -> i64 {
        self.cursor += 1;
        self.cursor
    }

    pub(crate) fn collection_key(&self, id: i64) -> Key {
        Key::from_bytes(*self.collection_keys.get(&id).expect("collection first").as_bytes())
    }

    pub(crate) fn client(&self, user_id: i64) -> Client {
        Client {
            session: Session::new(
                ApiConfig::new(ORIGIN.into()),
                user_id,
                Key::from_bytes(*self.master.as_bytes()),
                Key::generate(),
                SecretKey::try_from_slice(self.secret.as_bytes()).unwrap(),
            )
            .unwrap(),
            thumbnails: Api::new(Http::new().unwrap(), ApiConfig::new(ORIGIN.into())),
            production: false,
            verifier: Default::default(),
            token: ente_core::crypto::SecretString::new("test-token".into()),
        }
    }

    // reason: the fixture mirrors a JSON literal owned by the test; it only borrows it.
    #[expect(clippy::needless_pass_by_value)]
    pub(crate) fn collection(
        &mut self,
        id: i64,
        owner: i64,
        name: &str,
        kind: &str,
        visibility: &str,
        public: Option<Value>,
    ) -> anyhow::Result<()> {
        let key = Key::generate();
        let remote = collection_json(
            id,
            owner,
            name,
            kind,
            &key,
            &self.master,
            &self.secret,
            owner == self.user,
            public.as_ref(),
        )?;
        let json = serde_json::to_string(&remote)?;
        let cursor = self.tick();
        lock(&self.store).apply_collections(
            &[(
                id,
                Some(ente_store::Collection {
                    id,
                    name: name.into(),
                    kind: kind.into(),
                    visibility: visibility.into(),
                    remote_json: json.clone(),
                }),
            )],
            &[],
            cursor,
        )?;
        self.collection_keys.insert(id, key);
        self.collection_json.insert(id, json);
        Ok(())
    }

    /// Merge plain top-level fields (sharees, publicURLs, public name, ...).
    // reason: the fixture mirrors a JSON literal owned by the test; it only borrows it.
    #[expect(clippy::needless_pass_by_value)]
    pub(crate) fn collection_extra(&mut self, id: i64, extra: Value) -> anyhow::Result<()> {
        let json = self.collection_json.get(&id).cloned().expect("collection first");
        let mut remote: Value = serde_json::from_str(&json)?;
        if let Some(fields) = extra.as_object() {
            for (key, value) in fields {
                remote[key] = value.clone();
            }
        }
        self.reapply_collection(id, remote)
    }

    /// Encrypt a private or sharee magic metadata value with the collection key.
    // reason: the fixture mirrors a JSON literal owned by the test; it only borrows it.
    #[expect(clippy::needless_pass_by_value)]
    pub(crate) fn collection_magic(&mut self, id: i64, field: &str, value: Value) -> anyhow::Result<()> {
        let json = self.collection_json.get(&id).cloned().expect("collection first");
        let mut remote: Value = serde_json::from_str(&json)?;
        let key = Key::from_bytes(*self.collection_keys.get(&id).expect("collection key").as_bytes());
        remote[field] = sealed(&value, &key)?;
        self.reapply_collection(id, remote)
    }

    fn reapply_collection(&mut self, id: i64, value: Value) -> anyhow::Result<()> {
        let remote: ente_collections::client::Collection = serde_json::from_value(value)?;
        let existing = lock(&self.store).collection(id)?.expect("collection row");
        let json = serde_json::to_string(&remote)?;
        let cursor = self.tick();
        lock(&self.store).apply_collections(
            &[(
                id,
                Some(ente_store::Collection {
                    name: existing.name,
                    kind: existing.kind,
                    visibility: existing.visibility,
                    remote_json: json.clone(),
                    ..existing
                }),
            )],
            &[],
            cursor,
        )?;
        self.collection_json.insert(id, json);
        Ok(())
    }

    // reason: fixture builders mirror JSON literals; they only borrow their inputs.
    #[expect(clippy::too_many_arguments, clippy::needless_pass_by_value)]
    pub(crate) fn file(
        &mut self,
        id: i64,
        collection_id: i64,
        owner: i64,
        visibility: &str,
        metadata: Value,
        public: Option<Value>,
        size: Option<u64>,
    ) -> anyhow::Result<()> {
        let file_key = Key::generate();
        let collection_key = Key::from_bytes(
            *self
                .collection_keys
                .get(&collection_id)
                .expect("add the collection first")
                .as_bytes(),
        );
        let remote = file_json(
            id,
            collection_id,
            owner,
            &file_key,
            &collection_key,
            &metadata,
            public.as_ref(),
            size,
        )?;
        let json = serde_json::to_string(&remote)?;
        let creation_time = metadata["creationTime"].as_i64().unwrap_or(0);
        let kind = match metadata["fileType"].as_i64() {
            Some(1) => "video",
            Some(2) => "livephoto",
            _ => "image",
        };
        let width = public.as_ref().and_then(|p| p["w"].as_u64()).map(|w| w as u32);
        let height = public.as_ref().and_then(|p| p["h"].as_u64()).map(|h| h as u32);
        let cursor = self.tick();
        lock(&self.store).apply_files(
            collection_id,
            &[ente_store::FileChange {
                id,
                file: Some(ente_store::File {
                    owner_id: owner,
                    id,
                    title: metadata["title"].as_str().unwrap_or("Photo").into(),
                    creation_time,
                    kind: kind.into(),
                    width,
                    height,
                    visibility: visibility.into(),
                }),
                remote_json: json.clone(),
            }],
            &[],
            cursor,
        )?;
        // Mirror sync's caption fill: the public caption lands in `files.caption`.
        let caption = public.as_ref().and_then(|p| p["caption"].as_str()).map(str::to_string);
        if let Some(caption) = caption {
            lock(&self.store).set_captions(&[(id, Some(caption))], None, false)?;
        }
        self.file_json.insert(id, json);
        Ok(())
    }

    pub(crate) fn trash(&mut self, id: i64, collection_id: i64, delete_by: i64) -> anyhow::Result<()> {
        let cursor = self.tick();
        lock(&self.store).apply_files(
            collection_id,
            &[ente_store::FileChange {
                id,
                file: None,
                remote_json: "{}".into(),
            }],
            &[],
            cursor,
        )?;
        let file = self.file_json.get(&id).expect("add the file first").clone();
        let entry = json!({
            "file": serde_json::from_str::<Value>(&file)?,
            "isDeleted": false,
            "isRestored": false,
            "deleteBy": delete_by,
            "createdAt": 1,
            "updatedAt": 1,
        });
        let cursor = self.tick();
        lock(&self.store).apply_trash(
            &[ente_store::TrashChange {
                id,
                collection_id,
                removed: false,
                remote_json: entry.to_string(),
                file_json: Some(file),
                collection_json: self.collection_json.get(&collection_id).cloned(),
            }],
            cursor,
        )?;
        Ok(())
    }
}

pub(crate) fn metadata(title: &str, file_type: i64, creation_time: i64) -> Value {
    json!({
        "title": title,
        "fileType": file_type,
        "creationTime": creation_time,
        "modificationTime": creation_time + 1,
    })
}

// reason: fixture call sites build their query inline; a reference would add `&` noise to every call for no runtime gain.
#[allow(clippy::needless_pass_by_value)]
pub(crate) fn run_query(world: &World, client: &Client, query: Query) -> Result<QueryAnswer, QueryFailure> {
    execute(&world.store, client, &query, &QueryCancel::never())
}
