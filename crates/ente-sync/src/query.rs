//! Read queries over the synced replica. Everything runs on the blocking pool; the runner
//! publishes one tagged answer per admitted attempt. Results are bounded by rows, bytes and
//! a text cap; consumers advance by the returned count or an explicit next offset.
#[path = "query_fields.rs"]
mod fields;
#[path = "query_cancel.rs"]
mod query_cancel;
use fields::*;
pub(crate) use query_cancel::QueryCancel;

use crate::lock;
use crate::session::Client;
use ente_store::{File, SearchMatch, SearchResults, SearchSuggestions, Store, TrashRow};
use serde_json::Value;
use std::sync::Mutex;

/// Largest page any list query returns, whatever the caller asks for.
pub const MAX_QUERY_PAGE: usize = 1000;
/// Total album-name bytes an Albums page retains; the page stops early with `next_offset`.
pub const MAX_ALBUM_BYTES: usize = 256 * 1024;
/// Total item bytes a file or trash page retains; the page stops early.
pub const MAX_PAGE_BYTES: usize = 512 * 1024;
const MAX_TEXT_BYTES: usize = 512;
const MAX_CAPTION_BYTES: usize = 4096;
/// Raw trash rows one request may inspect, independent of how many decrypt.
const MAX_TRASH_SCAN: usize = 4096;

/// Identifies one query attempt. The caller mints attempts; the answer echoes both this
/// ticket and the query, so two callers with equal tickets cannot mistake each other's page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueryTicket {
    pub generation: u64,
    pub attempt: u64,
}

/// A consumer identity allocated by the engine, unique within one engine handle. Each event
/// consumer obtains one with `EngineHandle::query_owner()` and uses it for all its requests;
/// the answer echoes it, so two consumers with equal tickets and equal queries still receive
/// recognizable answers. Tickets are unique within an owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct QueryOwner(u64);

impl QueryOwner {
    pub(crate) const fn from_engine(value: u64) -> Self {
        Self(value)
    }

    #[cfg(test)]
    pub(crate) const fn test(value: u64) -> Self {
        Self(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueryRequest {
    pub owner: QueryOwner,
    pub ticket: QueryTicket,
    pub query: Query,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlbumSection {
    Normal,
    Archived,
    Hidden,
}

impl AlbumSection {
    fn visibility(self) -> &'static str {
        match self {
            Self::Normal => "visible",
            Self::Archived => "archived",
            Self::Hidden => "hidden",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlbumSort {
    Date,
    FileName,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShareRole {
    Viewer,
    Collaborator,
    Admin,
}

/// How the signed-in user reaches this album (official collection-summary attributes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Share {
    Owned,
    SharedOutgoing,
    SharedViaLink,
    SharedOnlyViaLink,
    Incoming { role: ShareRole },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PseudoCollectionKind {
    All,
    Archive,
    Hidden,
    Trash,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Query {
    /// Albums in one section, with real offset paging.
    Albums {
        section: AlbumSection,
        limit: usize,
        offset: usize,
    },
    /// One album's timeline, honoring the album's asc/sortBy settings.
    AlbumFiles {
        collection: i64,
        limit: usize,
        offset: usize,
    },
    /// Individually archived files.
    Archive { limit: usize, offset: usize },
    /// Files in the hidden album or with hidden visibility.
    Hidden { limit: usize, offset: usize },
    /// Trashed files; pages skip unreadable rows and return `next_offset`.
    Trash { limit: usize, offset: usize },
    /// Decrypted metadata, location and normal album membership for one file.
    FileDetails { file: i64 },
    /// Suggestion rows for a typed query (`docs/design/search.md`). S1 implements the
    /// matcher; the S0 answer is empty.
    SearchSuggestions { text: String },
    /// One page of a chosen suggestion's result set. S1 implements the matcher; the S0
    /// answer is an empty page.
    SearchResults {
        matches: SearchMatch,
        limit: usize,
        offset: usize,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum QueryAnswer {
    Albums(AlbumList),
    Files(Vec<File>),
    Trash(TrashList),
    /// Boxed because the details payload is much larger than the other answers.
    FileDetails(Box<FileDetails>),
    SearchSuggestions(SearchSuggestions),
    SearchResults(SearchResults),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AlbumList {
    pub albums: Vec<AlbumSummary>,
    /// All, Archive, Hidden and Trash summaries for the sidebar.
    pub pseudo: Vec<PseudoCollectionSummary>,
    /// Where the next page starts; `None` means the section is exhausted.
    pub next_offset: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AlbumSummary {
    pub id: i64,
    pub kind: CollectionKind,
    /// The decrypted album name sync stored (`ente_store::Collection::name`).
    pub name: String,
    pub owner_id: i64,
    pub share: Share,
    /// Files the album's own view lists (the same predicate as `AlbumFiles`).
    pub file_count: u64,
    /// `coverID` when the album contains that file, else newest (oldest when ascending).
    pub cover: Option<i64>,
    /// The album's newest file, like the official `latestFile`.
    pub latest_file: Option<i64>,
    /// Epoch microseconds from the collection record.
    pub updation_time: i64,
    pub archived: bool,
    pub pinned: bool,
    pub sharee_pinned: bool,
    pub asc: bool,
    pub sort_by: AlbumSort,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PseudoCollectionSummary {
    pub kind: PseudoCollectionKind,
    pub count: u64,
    pub cover: Option<i64>,
    pub latest: Option<i64>,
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
    /// Epoch microseconds (edited time over metadata creation time when present).
    pub creation_time: Option<i64>,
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
    /// Non-hidden albums containing the file; hidden and trash memberships are not exposed.
    pub albums: Vec<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrashItem {
    pub id: i64,
    /// Remote `ownerID` of the trashed file, for owner-filtered selections.
    pub owner_id: i64,
    pub title: String,
    pub kind: FileKind,
    pub creation_time: Option<i64>,
    pub modification_time: Option<i64>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// The album the file was in when it was trashed.
    pub collection: i64,
    /// Epoch microseconds after which the server permanently deletes the file; the UI
    /// formats this with its own clock.
    pub delete_by: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrashList {
    /// Trash cursor at answer time; Empty trash posts it as its cutoff.
    pub trash_cursor: i64,
    pub items: Vec<TrashItem>,
    /// Keyed trash rows (the same set the page walks); unreadable rows are skipped.
    pub total: u64,
    /// Where the next page starts; `None` means the trash is exhausted.
    pub next_offset: Option<usize>,
}

/// Why a query produced no answer. Every variant is terminal for its ticket.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueryFailure {
    LoginRequired,
    /// More than 16 queries are already running; retry later with a new attempt.
    Busy,
    /// The replica has no readable envelope for this file or collection.
    NotInReplica,
    /// A trash row lost its file or collection envelope.
    KeyMissing,
    /// A stored envelope could not be parsed or decrypted.
    Decrypt,
    /// The replica read failed.
    Store,
    /// The request was retired by sign-out/shutdown before it finished.
    Cancelled,
    /// A search query carried more text than `MAX_SEARCH_TEXT_BYTES`; terminal, and Retry
    /// with the same input cannot succeed.
    TooLarge,
}

#[derive(Debug)]
pub(crate) struct QueryDone {
    pub owner: QueryOwner,
    pub ticket: QueryTicket,
    pub result: Result<QueryAnswer, QueryFailure>,
}

pub(crate) fn page_limit(limit: usize) -> usize {
    limit.min(MAX_QUERY_PAGE)
}

pub(crate) fn execute(
    store: &Mutex<Store>,
    session: &Client,
    query: &Query,
    cancel: &QueryCancel,
) -> Result<QueryAnswer, QueryFailure> {
    if cancel.is_cancelled() {
        return Err(QueryFailure::Cancelled);
    }
    match query {
        Query::Albums { section, limit, offset } => albums(store, session, *section, *limit, *offset),
        Query::AlbumFiles {
            collection,
            limit,
            offset,
        } => album_files(store, session, *collection, *limit, *offset),
        Query::Archive { limit, offset } => {
            let files = lock(store)
                .archive(page_limit(*limit), *offset)
                .map_err(|_| QueryFailure::Store)?;
            Ok(QueryAnswer::Files(cap_files(files)))
        }
        Query::Hidden { limit, offset } => {
            let files = lock(store)
                .hidden(page_limit(*limit), *offset)
                .map_err(|_| QueryFailure::Store)?;
            Ok(QueryAnswer::Files(cap_files(files)))
        }
        Query::Trash { limit, offset } => trash(store, session, *limit, *offset, cancel),
        Query::FileDetails { file } => details(store, session, *file, cancel),
        Query::SearchSuggestions { text } => {
            let suggestions = lock(store).search_suggestions(text).map_err(|_| QueryFailure::Store)?;
            Ok(QueryAnswer::SearchSuggestions(suggestions))
        }
        Query::SearchResults { matches, limit, offset } => {
            let page = lock(store)
                .search_files(matches, page_limit(*limit), *offset)
                .map_err(|_| QueryFailure::Store)?;
            Ok(QueryAnswer::SearchResults(page))
        }
    }
}

#[derive(Default)]
struct PublicMeta {
    asc: bool,
    cover_id: Option<i64>,
    sort_by: Option<String>,
}

/// The album's public magic metadata, or defaults when absent/unreadable. Only the id is
/// logged: serde errors can quote decrypted values.
fn collection_public(remote: &ente_collections::client::Collection, session: &Client) -> PublicMeta {
    let Some(metadata) = &remote.pub_magic_metadata else {
        return PublicMeta::default();
    };
    let parsed = remote
        .open_key(session)
        .and_then(|key| metadata.decrypt(&key))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
    let Some(value) = parsed else {
        log::warn!("album {} public metadata is unreadable", remote.id);
        return PublicMeta::default();
    };
    PublicMeta {
        asc: value.get("asc").and_then(Value::as_bool).unwrap_or(false),
        cover_id: value.get("coverID").and_then(Value::as_i64),
        sort_by: value.get("sortBy").and_then(Value::as_str).map(str::to_owned),
    }
}

/// The album's private (owner) or sharee order metadata; pinned is `order == 1`.
fn collection_pinned(remote: &ente_collections::client::Collection, session: &Client, incoming: bool) -> bool {
    let metadata = if incoming {
        &remote.shared_magic_metadata
    } else {
        &remote.magic_metadata
    };
    let Some(metadata) = metadata else {
        return false;
    };
    remote
        .open_key(session)
        .and_then(|key| metadata.decrypt(&key))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|value| value.get("order").and_then(Value::as_i64))
        == Some(1)
}

fn share(remote: &ente_collections::client::Collection, user_id: i64) -> Share {
    let sharees = remote.extra.get("sharees").and_then(Value::as_array);
    let public_urls = remote.extra.get("publicURLs").and_then(Value::as_array);
    let has_sharees = sharees.is_some_and(|sharees| !sharees.is_empty());
    let has_links = public_urls.is_some_and(|urls| !urls.is_empty());
    if remote.owner.id != user_id {
        let role = sharees
            .and_then(|sharees| {
                sharees
                    .iter()
                    .find(|sharee| sharee.get("id").and_then(Value::as_i64) == Some(user_id))
            })
            .and_then(|sharee| sharee.get("role"))
            .and_then(Value::as_str);
        Share::Incoming {
            role: match role {
                Some("ADMIN") => ShareRole::Admin,
                Some("COLLABORATOR") => ShareRole::Collaborator,
                _ => ShareRole::Viewer,
            },
        }
    } else if has_sharees && has_links {
        Share::SharedViaLink
    } else if has_sharees {
        Share::SharedOutgoing
    } else if has_links {
        Share::SharedOnlyViaLink
    } else {
        Share::Owned
    }
}

fn albums(
    store: &Mutex<Store>,
    session: &Client,
    section: AlbumSection,
    limit: usize,
    offset: usize,
) -> Result<QueryAnswer, QueryFailure> {
    let limit = page_limit(limit);
    // The store read is bounded in input bytes too (`ente_store::MAX_READ_BYTES`); `cut`
    // means it stopped early with rows left.
    let (rows, cut) = lock(store)
        .albums(section.visibility(), limit.saturating_add(1), offset)
        .map_err(|_| QueryFailure::Store)?;
    // Decrypt outside the store lock, then read every album's stats and the sidebar from one
    // store snapshot.
    let mut prepared = Vec::with_capacity(rows.len().min(limit));
    let mut name_bytes = 0usize;
    let mut consumed = 0usize;
    for collection in rows.iter().take(limit) {
        if !prepared.is_empty()
            && name_bytes.saturating_add(collection.name.len().min(MAX_TEXT_BYTES)) > MAX_ALBUM_BYTES
        {
            break;
        }
        consumed += 1;
        if collection.remote_json.is_empty() {
            // An envelope over `ente_store::MAX_RECORD_BYTES` is consumed, not listed, so
            // paging still progresses past it.
            log::warn!("skipping oversized album record {}", collection.id);
            continue;
        }
        let mut name = collection.name.clone();
        cap_text(&mut name, MAX_TEXT_BYTES);
        name_bytes += name.len();
        let remote: ente_collections::client::Collection =
            serde_json::from_str(&collection.remote_json).map_err(|_| QueryFailure::NotInReplica)?;
        let public = collection_public(&remote, session);
        prepared.push((collection, remote, public, name));
    }
    let more = cut || rows.len() > consumed;
    let next_offset = (limit > 0 && more).then(|| offset.checked_add(consumed)).flatten();
    let hidden_section = section == AlbumSection::Hidden;
    let guard = lock(store);
    let mut albums = Vec::with_capacity(prepared.len());
    for (collection, remote, public, name) in prepared {
        let stats = guard
            .album_stats(collection.id, public.cover_id, hidden_section)
            .map_err(|_| QueryFailure::Store)?;
        albums.push(album_summary(session, collection, &remote, &public, name, &stats));
    }
    let pseudo = pseudo_summaries(&guard)?;
    drop(guard);
    Ok(QueryAnswer::Albums(AlbumList {
        albums,
        pseudo,
        next_offset,
    }))
}

fn album_summary(
    session: &Client,
    collection: &ente_store::Collection,
    remote: &ente_collections::client::Collection,
    public: &PublicMeta,
    name: String,
    stats: &ente_store::AlbumStats,
) -> AlbumSummary {
    let incoming = remote.owner.id != session.user_id;
    let cover =
        public
            .cover_id
            .filter(|_| stats.contains_cover)
            .or(if public.asc { stats.oldest } else { stats.newest });
    AlbumSummary {
        id: collection.id,
        kind: CollectionKind::from_name(&collection.kind),
        name,
        owner_id: remote.owner.id,
        share: share(remote, session.user_id),
        file_count: stats.file_count,
        cover,
        latest_file: stats.newest,
        updation_time: remote.updation_time,
        archived: collection.visibility == "archived",
        pinned: !incoming && collection_pinned(remote, session, false),
        sharee_pinned: incoming && collection_pinned(remote, session, true),
        asc: public.asc,
        sort_by: if public.sort_by.as_deref() == Some("fileName") {
            AlbumSort::FileName
        } else {
            AlbumSort::Date
        },
    }
}

fn pseudo_summaries(store: &Store) -> Result<Vec<PseudoCollectionSummary>, QueryFailure> {
    let stats = store.pseudo_stats().map_err(|_| QueryFailure::Store)?;
    let (trash_total, trash_rows) = store.trash_page(0, 1).map_err(|_| QueryFailure::Store)?;
    let trash_latest = trash_rows.first().map(|row| row.file_id);
    Ok(vec![
        PseudoCollectionSummary {
            kind: PseudoCollectionKind::All,
            count: stats.all_count,
            cover: stats.all_latest,
            latest: stats.all_latest,
        },
        PseudoCollectionSummary {
            kind: PseudoCollectionKind::Archive,
            count: stats.archive_count,
            cover: stats.archive_latest,
            latest: stats.archive_latest,
        },
        PseudoCollectionSummary {
            kind: PseudoCollectionKind::Hidden,
            count: stats.hidden_count,
            cover: stats.hidden_latest,
            latest: stats.hidden_latest,
        },
        PseudoCollectionSummary {
            kind: PseudoCollectionKind::Trash,
            count: trash_total,
            cover: None,
            latest: trash_latest,
        },
    ])
}

fn album_files(
    store: &Mutex<Store>,
    session: &Client,
    collection_id: i64,
    limit: usize,
    offset: usize,
) -> Result<QueryAnswer, QueryFailure> {
    let collection = lock(store)
        .collection(collection_id)
        .map_err(|_| QueryFailure::Store)?
        .ok_or(QueryFailure::NotInReplica)?;
    let remote: ente_collections::client::Collection =
        serde_json::from_str(&collection.remote_json).map_err(|_| QueryFailure::NotInReplica)?;
    let public = collection_public(&remote, session);
    let files = lock(store)
        .album_timeline(
            collection_id,
            public.sort_by.as_deref() == Some("fileName"),
            public.asc,
            page_limit(limit),
            offset,
        )
        .map_err(|_| QueryFailure::Store)?;
    Ok(QueryAnswer::Files(cap_files(files)))
}

fn trash(
    store: &Mutex<Store>,
    session: &Client,
    limit: usize,
    offset: usize,
    cancel: &QueryCancel,
) -> Result<QueryAnswer, QueryFailure> {
    let limit = page_limit(limit);
    // One store call carries both the total and the raw page, so an insert between them
    // cannot make next_offset skip a row. The scan is bounded independently of decrypts.
    let scan = if limit == 0 {
        0
    } else {
        limit.saturating_mul(4).min(MAX_TRASH_SCAN)
    };
    let (total, rows) = lock(store).trash_page(offset, scan).map_err(|_| QueryFailure::Store)?;
    let total_len = usize::try_from(total).unwrap_or(usize::MAX);
    let mut items = Vec::with_capacity(limit.min(rows.len()));
    let mut bytes = 0usize;
    let mut processed = 0usize;
    for row in rows {
        if cancel.is_cancelled() {
            return Err(QueryFailure::Cancelled);
        }
        processed += 1;
        let id = row.file_id;
        match trash_item(row, session) {
            Ok(item) => {
                let size = std::mem::size_of::<TrashItem>() + item.title.len();
                if !items.is_empty() && bytes.saturating_add(size) > MAX_PAGE_BYTES {
                    processed -= 1;
                    break;
                }
                bytes = bytes.saturating_add(size);
                items.push(item);
                if items.len() == limit {
                    break;
                }
            }
            Err(_) => {
                // One unrecoverable row must not hide later readable ones.
                log::warn!("skipping unreadable trash entry {id}");
            }
        }
    }
    let more = limit > 0 && offset.saturating_add(processed) < total_len;
    // Items keep the store's page order (deleteBy desc, file id desc) so one page and its
    // split pages agree; equal-deleteBy ties are a recorded parity gap (engine-queries.md).
    let trash_cursor = lock(store).cursor("trash").map_err(|_| QueryFailure::Store)?;
    Ok(QueryAnswer::Trash(TrashList {
        trash_cursor,
        items,
        total,
        next_offset: more.then(|| offset + processed),
    }))
}

fn trash_item(row: TrashRow, session: &Client) -> Result<TrashItem, QueryFailure> {
    let file_json = row.file_json.ok_or(QueryFailure::KeyMissing)?;
    let collection_json = row.collection_json.ok_or(QueryFailure::KeyMissing)?;
    let remote: ente_collections::client::File =
        serde_json::from_str(&file_json).map_err(|_| QueryFailure::NotInReplica)?;
    let collection: ente_collections::client::Collection =
        serde_json::from_str(&collection_json).map_err(|_| QueryFailure::NotInReplica)?;
    let collection_key = collection.open_key(session).map_err(|_| QueryFailure::Decrypt)?;
    let (_key, documents) = ente_photos::files::decrypt(&remote, &collection_key).map_err(|_| QueryFailure::Decrypt)?;
    let original = parse_value(&documents.original);
    let public = documents.public.as_deref().map(parse_value).unwrap_or(Value::Null);
    let entry: ente_collections::client::TrashEntry =
        serde_json::from_str(&row.remote_json).map_err(|_| QueryFailure::NotInReplica)?;
    let mut title = file_title(&public, &original);
    cap_text(&mut title, MAX_TEXT_BYTES);
    Ok(TrashItem {
        id: row.file_id,
        owner_id: entry.file.owner_id,
        title,
        kind: file_kind(&original),
        creation_time: file_creation(&public, &original),
        modification_time: i64_field(&original, "modificationTime"),
        width: dimension(&public, "w"),
        height: dimension(&public, "h"),
        collection: row.collection_id,
        delete_by: entry.delete_by,
    })
}

fn details(store: &Mutex<Store>, session: &Client, id: i64, cancel: &QueryCancel) -> Result<QueryAnswer, QueryFailure> {
    if cancel.is_cancelled() {
        return Err(QueryFailure::Cancelled);
    }
    if !lock(store).is_available(id).map_err(|_| QueryFailure::Store)? {
        return Err(QueryFailure::NotInReplica);
    }
    let envelope = lock(store).file_envelope(id).map_err(|_| QueryFailure::Store)?;
    let (file_json, collection_json) = envelope.ok_or(QueryFailure::NotInReplica)?;
    let remote: ente_collections::client::File =
        serde_json::from_str(&file_json).map_err(|_| QueryFailure::NotInReplica)?;
    let collection: ente_collections::client::Collection =
        serde_json::from_str(&collection_json).map_err(|_| QueryFailure::NotInReplica)?;
    let collection_key = collection.open_key(session).map_err(|_| QueryFailure::Decrypt)?;
    let (_key, documents) = ente_photos::files::decrypt(&remote, &collection_key).map_err(|_| QueryFailure::Decrypt)?;
    let original = parse_value(&documents.original);
    let public = documents.public.as_deref().map(parse_value).unwrap_or(Value::Null);
    let mut title = file_title(&public, &original);
    cap_text(&mut title, MAX_TEXT_BYTES);
    let mut caption = caption(&public);
    if let Some(text) = &mut caption {
        cap_text(text, MAX_CAPTION_BYTES);
    }
    let mut camera_make = text_field(&public, "cameraMake").map(|text| text.trim().to_owned());
    let mut camera_model = text_field(&public, "cameraModel").map(|text| text.trim().to_owned());
    for value in [&mut camera_make, &mut camera_model] {
        if let Some(text) = value {
            cap_text(text, MAX_TEXT_BYTES);
            if text.is_empty() {
                *value = None;
            }
        }
    }
    let width = dimension(&public, "w");
    let height = dimension(&public, "h");
    let megapixels = width
        .zip(height)
        .map(|(width, height)| f64::from(width) * f64::from(height) / 1_000_000.0);
    let albums = lock(store).albums_of(id).map_err(|_| QueryFailure::Store)?;
    // A sync that marked the file skipped while this decrypt ran must not publish the answer.
    if cancel.is_cancelled() {
        return Err(QueryFailure::Cancelled);
    }
    if !lock(store).is_available(id).map_err(|_| QueryFailure::Store)? {
        return Err(QueryFailure::NotInReplica);
    }
    Ok(QueryAnswer::FileDetails(Box::new(FileDetails {
        id,
        title,
        kind: file_kind(&original),
        creation_time: file_creation(&public, &original),
        modification_time: i64_field(&original, "modificationTime"),
        size_bytes: remote
            .extra
            .get("info")
            .and_then(|info| info.get("fileSize"))
            .and_then(Value::as_u64),
        width,
        height,
        megapixels,
        camera_make,
        camera_model,
        location: file_location(&public, &original),
        caption,
        duration_seconds: u64_field(&original, "duration"),
        albums,
    })))
}

fn cap_text(text: &mut String, max: usize) {
    if text.len() <= max {
        return;
    }
    let mut end = max;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    // Allocate the prefix rather than truncating the oversized backing allocation in place.
    *text = text[..end].to_owned();
}

fn cap_files(mut files: Vec<File>) -> Vec<File> {
    let mut bytes = 0usize;
    let mut kept = 0usize;
    for file in &mut files {
        cap_text(&mut file.title, MAX_TEXT_BYTES);
        let size = std::mem::size_of::<File>() + file.title.len();
        if kept > 0 && bytes.saturating_add(size) > MAX_PAGE_BYTES {
            break;
        }
        bytes = bytes.saturating_add(size);
        kept += 1;
    }
    files.truncate(kept);
    files
}

#[cfg(test)]
#[path = "query_fixtures.rs"]
mod fixtures;

#[cfg(test)]
#[path = "query_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "query_file_tests.rs"]
mod file_tests;
