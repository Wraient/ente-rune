use super::*;
use crate::session::Client;
use ente_core::{
    Session, b64,
    crypto::{Key, SecretKey, blob, secretbox},
    http::{Api, ApiConfig, Http},
};
use serde_json::{Value, json};

const ORIGIN: &str = "https://test.invalid";
const DAY: i64 = 86_400_000_000;

/// A synthetic replica built from real encrypted envelopes. Not a response from a service:
/// the collection and file keys and the metadata blobs are generated locally.
struct World {
    store: Mutex<Store>,
    master: Key,
    collection_keys: std::collections::HashMap<i64, Key>,
    collection_json: std::collections::HashMap<i64, String>,
    file_json: std::collections::HashMap<i64, String>,
    cursor: i64,
}

fn sealed(value: &Value, key: &Key) -> anyhow::Result<Value> {
    let blob = blob::encrypt(serde_json::to_string(value)?.as_bytes(), key)?;
    Ok(json!({
        "data": b64::encode(&blob.encrypted_data),
        "header": b64::encode(blob.decryption_header.as_bytes()),
    }))
}

fn collection_json(
    id: i64,
    owner: i64,
    name: &str,
    kind: &str,
    key: &Key,
    master: &Key,
    public: Option<&Value>,
) -> anyhow::Result<ente_collections::client::Collection> {
    let sealed_key = secretbox::encrypt(key.as_bytes(), master);
    let mut value = json!({
        "id": id,
        "owner": {"id": owner},
        "encryptedKey": b64::encode(&sealed_key.encrypted_data),
        "keyDecryptionNonce": b64::encode(sealed_key.nonce.as_bytes()),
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
    fn new() -> anyhow::Result<Self> {
        Ok(Self {
            store: Mutex::new(Store::memory()?),
            master: Key::generate(),
            collection_keys: std::collections::HashMap::new(),
            collection_json: std::collections::HashMap::new(),
            file_json: std::collections::HashMap::new(),
            cursor: 1,
        })
    }

    fn tick(&mut self) -> i64 {
        self.cursor += 1;
        self.cursor
    }

    fn client(&self, user_id: i64) -> Client {
        Client {
            session: Session::new(
                ApiConfig::new(ORIGIN.into()),
                user_id,
                Key::from_bytes(*self.master.as_bytes()),
                Key::generate(),
                SecretKey::try_from_slice(&[4; 32]).unwrap(),
            )
            .unwrap(),
            thumbnails: Api::new(Http::new().unwrap(), ApiConfig::new(ORIGIN.into())),
            production: false,
        }
    }

    // reason: the fixture mirrors a JSON literal owned by the test; it only borrows it.
    #[expect(clippy::needless_pass_by_value)]
    fn collection(
        &mut self,
        id: i64,
        owner: i64,
        name: &str,
        kind: &str,
        visibility: &str,
        public: Option<Value>,
    ) -> anyhow::Result<()> {
        let key = Key::generate();
        let remote = collection_json(id, owner, name, kind, &key, &self.master, public.as_ref())?;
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

    // reason: fixture builders mirror JSON literals; they only borrow their inputs.
    #[expect(clippy::too_many_arguments, clippy::needless_pass_by_value)]
    fn file(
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
        self.file_json.insert(id, json);
        Ok(())
    }

    /// The server removes the membership and reports the trash entry, which keeps the file
    /// and collection envelopes the key path needs.
    fn trash(&mut self, id: i64, collection_id: i64, delete_by: i64) -> anyhow::Result<()> {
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

fn metadata(title: &str, file_type: i64, creation_time: i64) -> Value {
    json!({
        "title": title,
        "fileType": file_type,
        "creationTime": creation_time,
        "modificationTime": creation_time + 1,
    })
}

fn run_query(world: &World, client: &Client, query: Query, now: i64) -> Result<QueryAnswer, QueryFailure> {
    execute(&world.store, client, query, now)
}

#[test]
fn fixture_albums_cover_cover_id_shared_favourites_and_hidden() -> anyhow::Result<()> {
    let mut world = World::new()?;
    // Owned album with an explicit cover id; file 12 is not the newest.
    world.collection(1, 7, "Holiday", "album", "visible", Some(json!({"coverID": 12})))?;
    world.file(11, 1, 7, "visible", metadata("a.jpg", 0, 300), None, None)?;
    world.file(12, 1, 7, "visible", metadata("b.jpg", 0, 200), None, None)?;
    world.file(13, 1, 7, "visible", metadata("c.jpg", 0, 100), None, None)?;
    // Shared with this account (owned by user 8).
    world.collection(2, 8, "Shared", "album", "visible", None)?;
    world.file(21, 2, 8, "visible", metadata("d.jpg", 0, 50), None, None)?;
    // The three special collections.
    world.collection(3, 7, "Favourites", "favorites", "visible", None)?;
    world.file(31, 3, 7, "visible", metadata("e.jpg", 0, 60), None, None)?;
    world.collection(4, 7, "Hidden", "defaultHidden", "hidden", None)?;
    world.file(41, 4, 7, "visible", metadata("f.jpg", 0, 70), None, None)?;
    // An archived album is a filter, not an album row.
    world.collection(5, 7, "Old", "album", "archived", None)?;
    world.file(51, 5, 7, "visible", metadata("g.jpg", 0, 80), None, None)?;
    // A cover id outside the album falls back to the newest file.
    world.collection(6, 7, "Fallback", "album", "visible", Some(json!({"coverID": 999})))?;
    world.file(61, 6, 7, "visible", metadata("h.jpg", 0, 10), None, None)?;
    world.file(62, 6, 7, "visible", metadata("i.jpg", 0, 20), None, None)?;
    // An ascending album uses its oldest file as the fallback cover.
    world.collection(7, 7, "Ascending", "album", "visible", Some(json!({"asc": true})))?;
    world.file(71, 7, 7, "visible", metadata("j.jpg", 0, 10), None, None)?;
    world.file(72, 7, 7, "visible", metadata("k.jpg", 0, 20), None, None)?;
    // Unreadable public metadata falls back to the newest file, never the whole album list.
    world.collection(
        8,
        7,
        "Bad metadata",
        "album",
        "visible",
        Some(json!({"asc": "not-a-bool"})),
    )?;
    world.file(81, 8, 7, "visible", metadata("l.jpg", 0, 10), None, None)?;
    world.file(82, 8, 7, "visible", metadata("m.jpg", 0, 20), None, None)?;

    let client = world.client(7);
    let QueryAnswer::Albums(list) = run_query(&world, &client, Query::Albums, 0).expect("albums") else {
        panic!("wrong answer");
    };
    assert!(!list.truncated);
    let album = |id: i64| list.albums.iter().find(|album| album.id == id).expect("album");
    assert_eq!(
        list.albums.iter().map(|album| album.id).collect::<Vec<_>>(),
        [1, 2, 3, 4, 6, 7, 8],
        "archived albums are absent"
    );
    assert_eq!(
        (album(1).kind, album(1).file_count, album(1).cover),
        (CollectionKind::Album, 3, Some(12))
    );
    assert!(!album(1).shared);
    assert_eq!((album(2).shared, album(2).file_count), (true, 1), "shared-with-me");
    assert_eq!(album(3).kind, CollectionKind::Favorites);
    assert_eq!((album(4).kind, album(4).file_count), (CollectionKind::Hidden, 1));
    assert_eq!(
        album(6).cover,
        Some(62),
        "an unknown coverID falls back to the newest file"
    );
    assert_eq!(
        album(7).cover,
        Some(71),
        "an ascending album falls back to the oldest file"
    );
    assert_eq!(
        album(8).cover,
        Some(82),
        "unreadable public metadata falls back to the newest file"
    );
    assert_eq!(album(1).name, "Holiday");
    Ok(())
}

#[test]
fn fixture_album_files_archive_hidden_and_trash_filter_visibility() -> anyhow::Result<()> {
    let mut world = World::new()?;
    world.collection(1, 7, "Album", "album", "visible", None)?;
    world.file(1, 1, 7, "visible", metadata("one.jpg", 0, 100), None, None)?;
    world.file(2, 1, 7, "archived", metadata("two.jpg", 0, 200), None, Some(2048))?;
    world.file(3, 1, 7, "hidden", metadata("three.jpg", 0, 300), None, None)?;
    world.file(4, 1, 7, "visible", metadata("four.jpg", 0, 400), None, None)?;
    world.collection(4, 7, "Hidden", "defaultHidden", "hidden", None)?;
    world.file(41, 4, 7, "visible", metadata("hidden.jpg", 0, 70), None, None)?;
    world.collection(5, 7, "Old album", "album", "archived", None)?;
    world.file(51, 5, 7, "visible", metadata("old.jpg", 0, 80), None, None)?;

    let now = 1_000 * DAY;
    let delete_by = now + 3 * DAY + 1;
    world.trash(4, 1, delete_by)?;

    let client = world.client(7);
    let files = |kind: Query| match run_query(&world, &client, kind, now).expect("query") {
        QueryAnswer::Files(files) => files.into_iter().map(|file| file.id).collect::<Vec<_>>(),
        other => panic!("wrong answer: {other:?}"),
    };
    assert_eq!(
        files(Query::AlbumFiles {
            collection: 1,
            limit: 10,
            offset: 0
        }),
        [1]
    );
    assert_eq!(
        files(Query::AlbumFiles {
            collection: 4,
            limit: 10,
            offset: 0
        }),
        [41]
    );
    assert_eq!(
        files(Query::AlbumFiles {
            collection: 5,
            limit: 10,
            offset: 0
        }),
        [51],
        "the archived album's own view reaches its files"
    );
    assert_eq!(files(Query::Archive { limit: 10, offset: 0 }), [2]);
    assert_eq!(files(Query::Hidden { limit: 10, offset: 0 }), [3, 41]);
    assert!(
        files(Query::AlbumFiles {
            collection: 1,
            limit: 0,
            offset: 0
        })
        .is_empty(),
        "an empty page stays empty"
    );

    let QueryAnswer::Trash(items) =
        run_query(&world, &client, Query::Trash { limit: 10, offset: 0 }, now).expect("trash")
    else {
        panic!("wrong answer");
    };
    assert_eq!(items.len(), 1);
    assert_eq!(
        (items[0].id, items[0].collection, items[0].days_left),
        (4, 1, 4),
        "days left rounds up like the official mobile overlay"
    );
    assert_eq!(items[0].title, "four.jpg");

    // A legacy trash row without a key path is skipped, not allowed to hide the valid page.
    let cursor = world.tick();
    lock(&world.store).apply_trash(
        &[ente_store::TrashChange {
            id: 99,
            collection_id: 1,
            removed: false,
            remote_json: r#"{"deleteBy":1}"#.into(),
            file_json: None,
            collection_json: None,
        }],
        cursor,
    )?;
    let QueryAnswer::Trash(items) = run_query(&world, &client, Query::Trash { limit: 10, offset: 0 }, now)
        .expect("one unrecoverable legacy row must not fail the page")
    else {
        panic!("wrong answer");
    };
    assert_eq!(items.iter().map(|item| item.id).collect::<Vec<_>>(), [4]);
    Ok(())
}

#[test]
fn fixture_file_details_decrypts_metadata_and_survives_trash() -> anyhow::Result<()> {
    let mut world = World::new()?;
    world.collection(1, 7, "Album", "album", "visible", None)?;
    world.file(
        33,
        1,
        7,
        "visible",
        json!({
            "title": "IMG_0001.jpg",
            "fileType": 1,
            "creationTime": 1000,
            "modificationTime": 2000,
            "duration": 42,
            "latitude": 0.0,
            "longitude": 0.0,
        }),
        Some(json!({
            "editedName": "Beach",
            "editedTime": 1500,
            "w": 4000,
            "h": 3000,
            "caption": "Sunset",
            "cameraMake": "  Ente  ",
            "cameraModel": "Cam 1",
            "lat": 12.5,
            "long": -7.25,
        })),
        Some(12_345),
    )?;

    let client = world.client(7);
    let QueryAnswer::FileDetails(details) =
        run_query(&world, &client, Query::FileDetails { file: 33 }, 0).expect("details")
    else {
        panic!("wrong answer");
    };
    assert_eq!(details.id, 33);
    assert_eq!(details.title, "Beach");
    assert_eq!(details.kind, FileKind::Video);
    assert_eq!((details.creation_time, details.modification_time), (1500, Some(2000)));
    assert_eq!(details.size_bytes, Some(12_345));
    assert_eq!((details.width, details.height), (Some(4000), Some(3000)));
    assert_eq!(details.megapixels, Some(12.0));
    assert_eq!(
        details.location,
        Some(GeoPoint {
            latitude: 12.5,
            longitude: -7.25
        })
    );
    assert_eq!(details.caption.as_deref(), Some("Sunset"));
    assert_eq!(
        (details.camera_make.as_deref(), details.camera_model.as_deref()),
        (Some("Ente"), Some("Cam 1"))
    );
    assert_eq!(details.duration_seconds, Some(42));
    assert_eq!(details.albums, [1]);

    // The same envelope is reachable after the membership is gone: trash keys live in the
    // trash row, and details still reports the album it was trashed from.
    world.trash(33, 1, 30 * DAY)?;
    let QueryAnswer::FileDetails(details) =
        run_query(&world, &client, Query::FileDetails { file: 33 }, 0).expect("trashed details")
    else {
        panic!("wrong answer");
    };
    assert_eq!((details.title.as_str(), details.albums.as_slice()), ("Beach", &[1][..]));
    Ok(())
}

#[test]
fn query_gate_retires_older_attempts_and_bounds_pages_and_days() {
    let mut gate = QueryGate::default();
    let archive = Query::Archive { limit: 10, offset: 0 };
    let ticket = |attempt| QueryTicket { generation: 1, attempt };
    assert!(gate.admit(1, ticket(1), archive));
    assert!(gate.admit(1, ticket(2), archive));
    assert!(!gate.finish(ticket(1), archive), "the older attempt is retired");
    assert!(gate.finish(ticket(2), archive));
    assert!(!gate.finish(ticket(2), archive), "an answer is published once");
    assert!(!gate.admit(1, ticket(0), archive), "attempt 0 is never admitted");
    assert!(!gate.admit(2, ticket(3), archive), "another worker generation is stale");
    assert_eq!(page_limit(usize::MAX), MAX_QUERY_PAGE);
    assert_eq!(page_limit(10), 10);
    assert_eq!(days_left(DAY, 0), 1);
    assert_eq!(days_left(DAY + 1, 0), 2, "a partial day rounds up");
    assert_eq!(days_left(DAY - 1, 0), 1);
    assert_eq!(days_left(0, DAY), -1);
    assert_eq!(days_left(-1, 0), 0, "a deadline inside the current day is zero");
}
