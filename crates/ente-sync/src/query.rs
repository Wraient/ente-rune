//! Read queries over the synced replica. Everything runs on the blocking pool; the runner
//! publishes one tagged answer per live attempt (`MAX_QUERY_PAGE`, `MAX_QUERY_ALBUMS` bound it).

use crate::lock;
use crate::session::Client;
use ente_store::{File, Store};
use std::{
    collections::HashMap,
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

/// Largest page a timeline query returns, whatever the caller asks for.
pub const MAX_QUERY_PAGE: usize = 1000;
/// Largest album list a query returns; `AlbumList::truncated` says more rows exist.
pub const MAX_QUERY_ALBUMS: usize = 1024;
pub const MAX_ALBUM_BYTES: usize = 256 * 1024;

/// One query attempt; the consumer ignores an answer whose attempt it no longer holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct QueryTicket {
    pub generation: u64,
    pub attempt: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueryRequest {
    pub ticket: QueryTicket,
    pub query: Query,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Query {
    /// Visible owned and shared albums plus Favourites, Uncategorized and Hidden.
    Albums,
    /// One album's timeline, same item shape as `Command::LoadTimeline`.
    AlbumFiles {
        collection: i64,
        limit: usize,
        offset: usize,
    },
    /// Individually archived files.
    Archive { limit: usize, offset: usize },
    /// Files in the hidden album or with hidden visibility.
    Hidden { limit: usize, offset: usize },
    /// Trashed files with the days left before permanent deletion.
    Trash { limit: usize, offset: usize },
    /// Decrypted metadata, location and album membership for one file.
    FileDetails { file: i64 },
}

#[derive(Clone, Debug, PartialEq)]
pub enum QueryAnswer {
    Albums(AlbumList),
    Files(Vec<File>),
    Trash(Vec<TrashItem>),
    /// Boxed because the details payload is much larger than the other answers.
    FileDetails(Box<FileDetails>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AlbumList {
    pub albums: Vec<AlbumSummary>,
    /// True when more albums exist than [`MAX_QUERY_ALBUMS`]; the list is the first page.
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AlbumSummary {
    pub id: i64,
    pub kind: CollectionKind,
    /// The decrypted album name sync stored (`ente_store::Collection::name`).
    pub name: String,
    /// Files the album's own view lists (the same predicate as `AlbumFiles`).
    pub file_count: u64,
    /// `coverID` when the album contains that file, else newest (oldest when ascending).
    pub cover: Option<i64>,
    pub shared: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CollectionKind {
    Album,
    Folder,
    Favorites,
    Uncategorized,
    Hidden,
    Quicklink,
    /// A kind a newer client wrote that this build does not interpret yet.
    Unknown,
}

impl CollectionKind {
    fn from_name(name: &str) -> Self {
        match name {
            "album" => Self::Album,
            "folder" => Self::Folder,
            "favorites" => Self::Favorites,
            "uncategorized" => Self::Uncategorized,
            "defaultHidden" => Self::Hidden,
            "quicklink" => Self::Quicklink,
            _ => Self::Unknown,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    Image,
    Video,
    Live,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GeoPoint {
    pub latitude: f64,
    pub longitude: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FileDetails {
    pub id: i64,
    pub title: String,
    pub kind: FileKind,
    /// Epoch microseconds (the edited time when one exists, like the official file).
    pub creation_time: i64,
    pub modification_time: Option<i64>,
    pub size_bytes: Option<u64>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub megapixels: Option<f64>,
    pub camera_make: Option<String>,
    pub camera_model: Option<String>,
    pub location: Option<GeoPoint>,
    pub caption: Option<String>,
    pub duration_seconds: Option<u64>,
    /// Every album that still contains the file, including the album it was trashed from.
    pub albums: Vec<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrashItem {
    pub id: i64,
    pub title: String,
    pub kind: FileKind,
    pub creation_time: i64,
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// The album the file was in when it was trashed.
    pub collection: i64,
    /// Epoch microseconds after which the server permanently deletes the file.
    pub delete_by: i64,
    /// Ceiling days until `delete_by`, like `file_icons_widget.dart:161-165`.
    pub days_left: i64,
}

/// Why a query produced no answer; every variant is terminal for its ticket.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QueryFailure {
    /// The engine has no signed-in session.
    LoginRequired,
    /// Too many queries are already in flight; the caller may retry the same attempt.
    Busy,
    /// The replica or a stored envelope could not be read or decrypted.
    Unavailable(String),
}

#[derive(Debug)]
pub(crate) struct QueryDone {
    pub ticket: QueryTicket,
    pub result: Result<QueryAnswer, QueryFailure>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum QuerySlot {
    Albums,
    AlbumFiles(i64),
    Archive,
    Hidden,
    Trash,
    FileDetails(i64),
}

impl Query {
    fn slot(self) -> QuerySlot {
        match self {
            Self::Albums => QuerySlot::Albums,
            Self::AlbumFiles { collection, .. } => QuerySlot::AlbumFiles(collection),
            Self::Archive { .. } => QuerySlot::Archive,
            Self::Hidden { .. } => QuerySlot::Hidden,
            Self::Trash { .. } => QuerySlot::Trash,
            Self::FileDetails { file } => QuerySlot::FileDetails(file),
        }
    }
}

/// Remembers the newest admitted attempt per slot; only a completion the gate still holds
/// is published, so an answer for a retired attempt changes nothing.
#[derive(Default)]
pub(crate) struct QueryGate {
    current: HashMap<QuerySlot, u64>,
}

impl QueryGate {
    pub(crate) fn admit(&mut self, worker_generation: u64, ticket: QueryTicket, query: Query) -> bool {
        if ticket.generation != worker_generation || ticket.attempt == 0 {
            return false;
        }
        let latest = self.current.entry(query.slot()).or_insert(0);
        if ticket.attempt <= *latest {
            return false;
        }
        *latest = ticket.attempt;
        true
    }

    pub(crate) fn finish(&mut self, ticket: QueryTicket, query: Query) -> bool {
        let slot = query.slot();
        if self.current.get(&slot) == Some(&ticket.attempt) {
            self.current.remove(&slot);
            return true;
        }
        false
    }
}

pub(crate) fn page_limit(limit: usize) -> usize {
    limit.min(MAX_QUERY_PAGE)
}

// reason: trash expiry is an absolute server epoch; tests inject `now_micros` explicitly.
#[expect(clippy::disallowed_methods)]
pub(crate) fn now_micros() -> Result<i64, QueryFailure> {
    let elapsed = SystemTime::now().duration_since(UNIX_EPOCH).map_err(failed)?;
    i64::try_from(elapsed.as_micros()).map_err(failed)
}

pub(crate) fn execute(
    store: &Mutex<Store>,
    session: &Client,
    query: Query,
    now_micros: i64,
) -> Result<QueryAnswer, QueryFailure> {
    match query {
        Query::Albums => albums(store, session),
        Query::AlbumFiles {
            collection,
            limit,
            offset,
        } => Ok(QueryAnswer::Files(
            lock(store)
                .album_timeline(collection, page_limit(limit), offset)
                .map_err(failed)?,
        )),
        Query::Archive { limit, offset } => Ok(QueryAnswer::Files(
            lock(store).archive(page_limit(limit), offset).map_err(failed)?,
        )),
        Query::Hidden { limit, offset } => Ok(QueryAnswer::Files(
            lock(store).hidden(page_limit(limit), offset).map_err(failed)?,
        )),
        Query::Trash { limit, offset } => trash(store, session, page_limit(limit), offset, now_micros),
        Query::FileDetails { file } => details(store, session, file),
    }
}

fn failed(error: impl std::fmt::Display) -> QueryFailure {
    QueryFailure::Unavailable(error.to_string())
}

#[derive(Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct CollectionPublic {
    #[serde(default)]
    asc: bool,
    /// The official key is `coverID`, which `rename_all` alone would spell `coverId`.
    #[serde(default, rename = "coverID")]
    cover_id: Option<i64>,
}

/// The album's public magic metadata, or defaults when absent/unreadable: a cover is
/// cosmetic and must not hide the album list.
fn collection_public(remote: &ente_collections::client::Collection, session: &Client) -> CollectionPublic {
    let Some(metadata) = &remote.pub_magic_metadata else {
        return CollectionPublic::default();
    };
    let parsed = (|| -> anyhow::Result<CollectionPublic> {
        let key = remote.open_key(session)?;
        let bytes = metadata.decrypt(&key)?;
        Ok(serde_json::from_slice(&bytes)?)
    })();
    parsed.unwrap_or_else(|_| {
        // Log the id only: serde errors can quote decrypted metadata values.
        log::warn!("album {} public metadata is unreadable", remote.id);
        CollectionPublic::default()
    })
}

fn albums(store: &Mutex<Store>, session: &Client) -> Result<QueryAnswer, QueryFailure> {
    // One extra row tells the caller the list was truncated without growing the event.
    let rows = lock(store).albums(MAX_QUERY_ALBUMS + 1).map_err(failed)?;
    let mut truncated = rows.len() > MAX_QUERY_ALBUMS;
    let mut albums = Vec::with_capacity(rows.len().min(MAX_QUERY_ALBUMS));
    let mut name_bytes = 0usize;
    for row in rows.into_iter().take(MAX_QUERY_ALBUMS) {
        if name_bytes.saturating_add(row.collection.name.len()) > MAX_ALBUM_BYTES {
            truncated = true;
            break;
        }
        name_bytes += row.collection.name.len();
        let remote: ente_collections::client::Collection =
            serde_json::from_str(&row.collection.remote_json).map_err(failed)?;
        let public = collection_public(&remote, session);
        let mut cover = None;
        if let Some(id) = public.cover_id
            && lock(store).album_contains(row.collection.id, id).map_err(failed)?
        {
            cover = Some(id);
        }
        albums.push(AlbumSummary {
            id: row.collection.id,
            kind: CollectionKind::from_name(&row.collection.kind),
            name: row.collection.name,
            file_count: row.file_count,
            cover: cover.or(if public.asc { row.oldest } else { row.newest }),
            shared: remote.owner.id != session.user_id,
        });
    }
    Ok(QueryAnswer::Albums(AlbumList { albums, truncated }))
}

#[derive(Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct FilePublic {
    #[serde(default)]
    camera_make: Option<String>,
    #[serde(default)]
    camera_model: Option<String>,
}

fn trimmed(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

fn details(store: &Mutex<Store>, session: &Client, id: i64) -> Result<QueryAnswer, QueryFailure> {
    let envelope = lock(store).file_envelope(id).map_err(failed)?;
    let (file_json, collection_json) =
        envelope.ok_or_else(|| QueryFailure::Unavailable("file is not in the replica".into()))?;
    let remote: ente_collections::client::File = serde_json::from_str(&file_json).map_err(failed)?;
    let collection: ente_collections::client::Collection = serde_json::from_str(&collection_json).map_err(failed)?;
    // Decryption runs on the blocking worker that called this function, never the UI thread.
    let collection_key = collection.open_key(session).map_err(failed)?;
    let (key, documents) = ente_photos::files::decrypt(&remote, &collection_key).map_err(failed)?;
    let file = ente_photos::files::interpret(&remote, &key, &documents, session.user_id).map_err(failed)?;
    let public = documents
        .public
        .as_deref()
        .map(serde_json::from_slice::<FilePublic>)
        .transpose()
        .map_err(failed)?
        .unwrap_or_default();
    let albums = lock(store).albums_of(id).map_err(failed)?;
    // Missing dimensions stay unknown: a megapixel count from one axis would be invented.
    let megapixels = file
        .width
        .zip(file.height)
        .map(|(width, height)| f64::from(width) * f64::from(height) / 1_000_000.0);
    Ok(QueryAnswer::FileDetails(Box::new(FileDetails {
        id: file.id,
        title: file.name,
        kind: file_kind(file.kind),
        creation_time: file.created_at_micros,
        modification_time: file.modified_at_micros,
        size_bytes: file.size,
        width: file.width,
        height: file.height,
        megapixels,
        camera_make: trimmed(public.camera_make),
        camera_model: trimmed(public.camera_model),
        location: file.location.map(|location| GeoPoint {
            latitude: location.latitude,
            longitude: location.longitude,
        }),
        caption: file.caption,
        duration_seconds: file.duration_seconds,
        albums,
    })))
}

fn trash(
    store: &Mutex<Store>,
    session: &Client,
    limit: usize,
    offset: usize,
    now_micros: i64,
) -> Result<QueryAnswer, QueryFailure> {
    let rows = lock(store).trash(limit, offset).map_err(failed)?;
    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        let id = row.file_id;
        match trash_item(row, session, now_micros) {
            Ok(item) => items.push(item),
            // One unrecoverable legacy row must not hide the rest of the page.
            Err(error) => log::warn!("skipping trash entry {id}: {error:?}"),
        }
    }
    Ok(QueryAnswer::Trash(items))
}

fn trash_item(row: ente_store::TrashRow, session: &Client, now_micros: i64) -> Result<TrashItem, QueryFailure> {
    let file_json = row
        .file_json
        .ok_or_else(|| QueryFailure::Unavailable("trash entry has no file key".into()))?;
    let collection_json = row
        .collection_json
        .ok_or_else(|| QueryFailure::Unavailable("trash entry has no collection key".into()))?;
    let remote: ente_collections::client::File = serde_json::from_str(&file_json).map_err(failed)?;
    let collection: ente_collections::client::Collection = serde_json::from_str(&collection_json).map_err(failed)?;
    let collection_key = collection.open_key(session).map_err(failed)?;
    let (key, documents) = ente_photos::files::decrypt(&remote, &collection_key).map_err(failed)?;
    let file = ente_photos::files::interpret(&remote, &key, &documents, session.user_id).map_err(failed)?;
    let entry: ente_collections::client::TrashEntry = serde_json::from_str(&row.remote_json).map_err(failed)?;
    Ok(TrashItem {
        id: row.file_id,
        title: file.name,
        kind: file_kind(file.kind),
        creation_time: file.created_at_micros,
        width: file.width,
        height: file.height,
        collection: row.collection_id,
        delete_by: entry.delete_by,
        days_left: days_left(entry.delete_by, now_micros),
    })
}

/// Ceiling days until `delete_by` (official mobile overlay); overdue is zero or negative.
fn days_left(delete_by: i64, now_micros: i64) -> i64 {
    const MICROS_PER_DAY: i128 = 86_400_000_000;
    let remaining = i128::from(delete_by) - i128::from(now_micros);
    let days = remaining.div_euclid(MICROS_PER_DAY) + i128::from(remaining.rem_euclid(MICROS_PER_DAY) != 0);
    i64::try_from(days).unwrap_or(if days.is_negative() { i64::MIN } else { i64::MAX })
}

fn file_kind(kind: ente_photos::files::Kind) -> FileKind {
    match kind {
        ente_photos::files::Kind::Image => FileKind::Image,
        ente_photos::files::Kind::Video => FileKind::Video,
        ente_photos::files::Kind::LivePhoto => FileKind::Live,
        ente_photos::files::Kind::Unknown => FileKind::Unknown,
    }
}

#[cfg(test)]
#[path = "query_tests.rs"]
mod tests;
