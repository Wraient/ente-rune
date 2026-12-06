//! One timeline entry: its file identity, sort key, local day and badge kind.

#![forbid(unsafe_code)]

use jiff::civil::Date;

/// The file kinds the grid draws a type badge for, from the replica's `files.kind`
/// (`web/packages/media/file-type.ts:1` `FileType` at ente 82415ed; `ente-photos` maps 0/1/2 to
/// image/video/livephoto).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FileKind {
    #[default]
    Image,
    Video,
    LivePhoto,
    Unknown,
}

impl FileKind {
    /// `ente_store::File::kind` is the upstream kind name (or an unreadable record's fallback).
    /// Only the two kinds Electron overlays get a badge; anything else draws none.
    pub fn from_store(kind: &str) -> Self {
        match kind {
            "image" => Self::Image,
            "video" => Self::Video,
            "livephoto" => Self::LivePhoto,
            _ => Self::Unknown,
        }
    }
}

/// One timeline entry: a file id, its timeline sort key, the local day it was taken and its
/// type badge. Still 24 bytes with `kind` packed after `day` (the 4096-tombstone budget in
/// machine.rs counts it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Item {
    pub id: i64,
    /// Epoch microseconds; the timeline orders newest first, then id descending.
    pub creation_time: i64,
    pub day: Date,
    pub kind: FileKind,
}
