//! Source, spool, metadata and thumbnail adapters for the upload runner seams.
//!
//! `FileSource` reopens a registered path per stage and stamps it with size/mtime so the
//! runner can detect replacement. `DiskSpool` keeps ciphertext bodies on disk: `write_body`
//! publishes by temp-file + fsync + rename, so an interrupted write never leaves a body the
//! runner could mistake for complete. Quota accounting and startup sweep belong to the
//! durable-journal slice (4a).
//!
//! `BasicMetadataReader` and `FallbackThumbnailer` are deliberately minimal until the EXIF
//! (3a) and thumbnail (3b) slices land: they return reference-shaped payloads (the runner
//! encrypts them exactly like the real ones) but carry no EXIF fidelity and only a 1x1
//! fallback JPEG, mirroring the official fallback (`upload-service.ts:1127-1132`). They keep
//! a real single-file upload working end to end without claiming metadata parity.
use ente_core::{b64, crypto::SecretVec};
use ente_upload::{
    MediaKind, MetadataInput, MetadataPayload, MetadataReader, OpenedSource, Source, SourceError, SourceId,
    SourceStamp, Spool, SpoolId, Thumbnail, ThumbnailInput, Thumbnailer,
};
use std::{
    collections::HashMap,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::Mutex,
    time::UNIX_EPOCH,
};

pub struct FileSource {
    paths: Mutex<HashMap<SourceId, PathBuf>>,
}

impl FileSource {
    pub fn new() -> Self {
        Self {
            paths: Mutex::new(HashMap::new()),
        }
    }

    pub fn register(&self, source: SourceId, path: impl Into<PathBuf>) {
        lock(&self.paths).insert(source, path.into());
    }

    /// Drops a registration (session dismissed); reopening it then reports Missing.
    pub fn unregister(&self, source: SourceId) {
        lock(&self.paths).remove(&source);
    }
}

impl Default for FileSource {
    fn default() -> Self {
        Self::new()
    }
}

impl Source for FileSource {
    fn open(&self, source: SourceId) -> Result<OpenedSource, SourceError> {
        let path = lock(&self.paths).get(&source).cloned().ok_or(SourceError::Missing)?;
        let metadata = std::fs::metadata(&path).map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                SourceError::Missing
            } else {
                SourceError::Io
            }
        })?;
        let modified = metadata
            .modified()
            .map_err(|_| SourceError::Io)?
            .duration_since(UNIX_EPOCH)
            .map_err(|_| SourceError::Io)?;
        let stamp = SourceStamp {
            size: metadata.len(),
            modified_ms: i64::try_from(modified.as_millis()).map_err(|_| SourceError::Io)?,
        };
        let reader = std::fs::File::open(&path).map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                SourceError::Missing
            } else {
                SourceError::Io
            }
        })?;
        Ok(OpenedSource {
            reader: Box::new(reader),
            stamp,
        })
    }
}

pub struct DiskSpool {
    dir: PathBuf,
}

impl DiskSpool {
    pub fn new(dir: impl AsRef<Path>) -> Self {
        Self {
            dir: dir.as_ref().to_owned(),
        }
    }

    fn body_path(&self, id: SpoolId) -> PathBuf {
        self.dir.join(format!("job{}-gen{}.body", id.job.get(), id.generation))
    }

    fn temp_path(&self, id: SpoolId) -> PathBuf {
        self.dir.join(format!("job{}-gen{}.tmp", id.job.get(), id.generation))
    }
}

impl Spool for DiskSpool {
    fn write_body(
        &self,
        id: SpoolId,
        write: &mut dyn FnMut(&mut dyn Write) -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let temp = self.temp_path(id);
        let published = (|| -> std::io::Result<()> {
            let mut file = std::fs::File::create(&temp)?;
            write(&mut file)?;
            file.flush()?;
            file.sync_all()?;
            drop(file);
            std::fs::rename(&temp, self.body_path(id))?;
            // Make the rename itself durable, not just the body bytes.
            #[cfg(unix)]
            std::fs::File::open(&self.dir)?.sync_all()?;
            Ok(())
        })();
        if published.is_err() {
            let _ = std::fs::remove_file(&temp);
        }
        published
    }

    fn open_body(&self, id: SpoolId) -> std::io::Result<Box<dyn Read + Send>> {
        Ok(Box::new(std::fs::File::open(self.body_path(id))?))
    }

    fn discard(&self, id: SpoolId) -> std::io::Result<()> {
        for path in [self.body_path(id), self.temp_path(id)] {
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
}

/// Minimal metadata payload until slice 3a: title, media type and stamp times (microseconds,
/// as the reference stores them). No EXIF/GPS/dimensions yet.
pub struct BasicMetadataReader;

impl MetadataReader for BasicMetadataReader {
    fn read(&self, input: MetadataInput<'_>) -> MetadataPayload {
        let micros = input.stamp.modified_ms.saturating_mul(1000);
        // Reference `FileType` numbers (`web/packages/media/file-type.ts:1`); the metadata
        // schema requires a number (`web/packages/media/file-metadata.ts:33`).
        let file_type = match input.kind {
            MediaKind::Image => 0,
            MediaKind::Video => 1,
        };
        let json = serde_json::json!({
            "title": input.title,
            "fileType": file_type,
            "creationTime": micros,
            "modificationTime": micros,
            "hash": input.hash.as_str(),
        })
        .to_string();
        MetadataPayload {
            json: SecretVec::new(json.into_bytes()),
            public: None,
        }
    }
}

/// 1x1 white JPEG, the reference-shaped fallback until slice 3b generates real thumbnails.
const FALLBACK_JPEG_B64: &str = "/9j/4AAQSkZJRgABAQEASABIAAD/2wBDAP//////////////////////////////////////////////////////////////////////////////////////2wBDAf//////////////////////////////////////////////////////////////////////////////////////wAARCAAQABADAREAAhEBAxEB/8QAFAABAAAAAAAAAAAAAAAAAAAACf/EABQQAQAAAAAAAAAAAAAAAAAAAAD/xAAUAQEAAAAAAAAAAAAAAAAAAAAA/8QAFBEBAAAAAAAAAAAAAAAAAAAAAP/aAAwDAQACEQMRAD8AvwH/2Q==";

pub struct FallbackThumbnailer;

impl Thumbnailer for FallbackThumbnailer {
    fn thumbnail(&self, _input: ThumbnailInput<'_>) -> Thumbnail {
        let jpeg = b64::decode(FALLBACK_JPEG_B64).unwrap_or_default();
        Thumbnail {
            jpeg: SecretVec::new(jpeg),
            has_static: true,
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}
