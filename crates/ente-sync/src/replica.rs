use crate::session::Client;
use crate::{Event, Events};
use anyhow::Result;
use ente_collections::client;
use ente_store::{Collection, File, FileChange, Store, TrashChange};
use std::sync::{Arc, Mutex};

pub async fn sync(session: Arc<Client>, store: Arc<Mutex<Store>>, events: &Events) -> Result<()> {
    let mut cursor = store.lock().unwrap().cursor("collections")?;
    loop {
        let page = client::diff(&session, cursor).await?;
        let next = page.cursor;
        let session = session.clone();
        let changes = tokio::task::spawn_blocking(move || -> Result<_> {
            page.collections
                .into_iter()
                .map(|remote| {
                    let id = remote.id;
                    if remote.is_deleted() {
                        return Ok((id, None));
                    }
                    let (key, documents) = ente_photos::collections::decrypt(&remote, &session)?;
                    let c = ente_photos::collections::interpret(
                        &remote,
                        &key,
                        &documents,
                        session.user_id,
                    )?;
                    Ok((
                        id,
                        Some(Collection {
                            id,
                            name: c.name,
                            kind: c.kind.name().into(),
                            visibility: c.visibility.name().into(),
                            remote_json: serde_json::to_string(&remote)?,
                        }),
                    ))
                })
                .collect::<Result<Vec<_>>>()
        })
        .await??;
        store.lock().unwrap().apply_collections(&changes, next)?;
        events.push(Event::SyncProgress(store.lock().unwrap().counts()?));
        if next <= cursor {
            break;
        }
        cursor = next;
    }
    let collections = store.lock().unwrap().collections()?;
    for collection in collections {
        let remote: client::Collection = serde_json::from_str(&collection.remote_json)?;
        let key = Arc::new(remote.open_key(&session)?);
        let mut cursor = store
            .lock()
            .unwrap()
            .cursor(&format!("files:{}", collection.id))?;
        loop {
            let page = client::files_diff(&session, collection.id, cursor).await?;
            let next = page.cursor;
            let more = page.has_more;
            let key = key.clone();
            let user_id = session.user_id;
            let changes = tokio::task::spawn_blocking(move || -> Result<_> {
                page.files
                    .into_iter()
                    .map(|remote| {
                        let id = remote.id;
                        let remote_json = serde_json::to_string(&remote)?;
                        let file = if remote.is_deleted() {
                            None
                        } else {
                            let (key, documents) = ente_photos::files::decrypt(&remote, &key)?;
                            let f =
                                ente_photos::files::interpret(&remote, &key, &documents, user_id)?;
                            Some(File {
                                id,
                                title: f.name,
                                creation_time: f.created_at_micros,
                                kind: f.kind.name().into(),
                                width: f.width,
                                height: f.height,
                                visibility: f.visibility.map_or("visible", |v| v.name()).into(),
                            })
                        };
                        Ok(FileChange {
                            id,
                            file,
                            remote_json,
                        })
                    })
                    .collect::<Result<Vec<_>>>()
            })
            .await??;
            store
                .lock()
                .unwrap()
                .apply_files(collection.id, &changes, next)?;
            events.push(Event::SyncProgress(store.lock().unwrap().counts()?));
            cursor = next;
            if !more {
                break;
            }
        }
    }
    let mut cursor = store.lock().unwrap().cursor("trash")?;
    loop {
        let page = client::trash_diff(&session, cursor).await?;
        let changes = page
            .entries
            .iter()
            .map(|e| {
                Ok(TrashChange {
                    id: e.file.id,
                    collection_id: e.file.collection_id,
                    removed: e.is_deleted || e.is_restored,
                    remote_json: serde_json::to_string(e)?,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        store.lock().unwrap().apply_trash(&changes, page.cursor)?;
        cursor = page.cursor;
        if !page.has_more {
            break;
        }
    }
    events.push(Event::SyncDone(store.lock().unwrap().counts()?));
    Ok(())
}
