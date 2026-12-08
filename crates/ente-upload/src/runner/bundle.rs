//! Per-job artifact ownership. The bundle is move-only across the worker boundary;
//! only the runner or the single in-flight worker ever holds it.
use super::seams::{
    BlobDescriptor, CommitEvidenceRecord, DuplicateMatch, JobId, MediaKind, MetadataPayload, ObjectDescriptor,
    PublicBlobDescriptor, SourceId, SourceStamp, SpoolId, Thumbnail, UploadUrl,
};
use crate::{Attempt, DedupeHash, Header, Key, Stage};
use ente_core::{
    b64,
    crypto::{SecretString, SecretVec},
};

#[derive(Debug)]
pub struct JobSpec {
    pub job: JobId,
    pub source: SourceId,
    pub collection_id: i64,
    pub collection_key: Key,
    pub title: SecretString,
    pub kind: MediaKind,
}

pub(crate) struct FileArtifact {
    pub(crate) header: Header,
    pub(crate) plaintext_size: u64,
    pub(crate) ciphertext_size: u64,
    pub(crate) object: Option<UploadUrl>,
    pub(crate) uploaded: bool,
}

pub(crate) struct BlobArtifact {
    pub(crate) header: Header,
    pub(crate) size: u64,
    pub(crate) ciphertext: SecretVec,
    pub(crate) object: Option<UploadUrl>,
    pub(crate) uploaded: bool,
}

pub(crate) struct MetaArtifact {
    pub(crate) header: Header,
    pub(crate) ciphertext: SecretVec,
}

pub(crate) struct PublicArtifact {
    pub(crate) version: u32,
    pub(crate) count: u64,
    pub(crate) header: Header,
    pub(crate) ciphertext: SecretVec,
}

pub(crate) struct WrappedKey {
    pub(crate) encrypted: SecretVec,
    pub(crate) nonce: SecretString,
}

/// Everything derived from one source generation. A restart at or before Encrypt
/// starts a fresh generation (and a fresh file key/header); later stages reuse the
/// exact ciphertext and only refresh the parts they name.
pub struct Bundle {
    pub(crate) job: JobId,
    pub(crate) attempt: Attempt,
    pub(crate) generation: u64,
    pub(crate) spec: JobSpec,
    pub(crate) stamp: Option<SourceStamp>,
    pub(crate) hash: Option<DedupeHash>,
    pub(crate) duplicate: Option<DuplicateMatch>,
    pub(crate) metadata: Option<MetadataPayload>,
    pub(crate) thumbnail: Option<Thumbnail>,
    pub(crate) encrypted_attempt: Option<Attempt>,
    pub(crate) file_key: Option<Key>,
    pub(crate) file: Option<FileArtifact>,
    pub(crate) thumb: Option<BlobArtifact>,
    pub(crate) meta: Option<MetaArtifact>,
    pub(crate) public: Option<PublicArtifact>,
    pub(crate) wrapped: Option<WrappedKey>,
    pub(crate) evidence: Option<CommitEvidenceRecord>,
}

impl Bundle {
    pub(crate) fn new(spec: JobSpec, attempt: Attempt) -> Self {
        Self {
            job: spec.job,
            attempt,
            generation: 0,
            spec,
            stamp: None,
            hash: None,
            duplicate: None,
            metadata: None,
            thumbnail: None,
            encrypted_attempt: None,
            file_key: None,
            file: None,
            thumb: None,
            meta: None,
            public: None,
            wrapped: None,
            evidence: None,
        }
    }

    pub(crate) fn spool_id(&self) -> SpoolId {
        SpoolId {
            job: self.job,
            generation: self.generation,
        }
    }

    /// Clear exactly the artifacts the restarted stage will produce again.
    /// Callers discard the old spool generation first when `fresh`.
    pub(crate) fn retire(&mut self, stage: Stage) {
        match stage {
            Stage::Read => {
                self.stamp = None;
                self.evidence = None;
                self.retire(Stage::Hash);
            }
            Stage::Hash => {
                self.hash = None;
                self.retire(Stage::Dedupe);
            }
            Stage::Dedupe => {
                self.duplicate = None;
                self.retire(Stage::Metadata);
            }
            Stage::Metadata => {
                self.metadata = None;
                self.retire(Stage::Thumbnail);
            }
            Stage::Thumbnail => {
                self.thumbnail = None;
                self.retire(Stage::Encrypt);
            }
            Stage::Encrypt => {
                self.encrypted_attempt = None;
                self.file_key = None;
                self.file = None;
                self.meta = None;
                self.public = None;
                self.wrapped = None;
                self.retire(Stage::UploadUrls);
            }
            Stage::UploadUrls => {
                if let Some(file) = &mut self.file {
                    file.object = None;
                    file.uploaded = false;
                }
                if let Some(thumb) = &mut self.thumb {
                    thumb.object = None;
                    thumb.uploaded = false;
                }
            }
            // PUT retries replay only the objects that have not been acknowledged.
            Stage::Put => {}
            Stage::Finalize | Stage::LinkExisting { .. } => self.evidence = None,
        }
    }

    /// Stages whose restart invalidates the ciphertext and every derived artifact.
    pub(crate) fn needs_fresh_artifacts(stage: Stage) -> bool {
        matches!(
            stage,
            Stage::Read | Stage::Hash | Stage::Dedupe | Stage::Metadata | Stage::Thumbnail | Stage::Encrypt
        )
    }

    pub(crate) fn file_descriptor(&self) -> Option<ObjectDescriptor> {
        let file = self.file.as_ref()?;
        let object = file.object.as_ref()?;
        Some(ObjectDescriptor {
            object_key: super::seams::copy_secret(&object.object_key),
            header: SecretString::new(b64::encode(file.header.as_bytes())),
            size: file.ciphertext_size,
        })
    }

    pub(crate) fn thumbnail_descriptor(&self) -> Option<ObjectDescriptor> {
        let thumb = self.thumb.as_ref()?;
        let object = thumb.object.as_ref()?;
        Some(ObjectDescriptor {
            object_key: super::seams::copy_secret(&object.object_key),
            header: SecretString::new(b64::encode(thumb.header.as_bytes())),
            size: thumb.size,
        })
    }

    pub(crate) fn metadata_descriptor(&self) -> Option<BlobDescriptor> {
        let meta = self.meta.as_ref()?;
        Some(BlobDescriptor {
            data: SecretVec::new(meta.ciphertext.to_vec()),
            header: SecretString::new(b64::encode(meta.header.as_bytes())),
        })
    }

    pub(crate) fn public_descriptor(&self) -> Option<PublicBlobDescriptor> {
        let public = self.public.as_ref()?;
        Some(PublicBlobDescriptor {
            version: public.version,
            count: public.count,
            data: SecretVec::new(public.ciphertext.to_vec()),
            header: SecretString::new(b64::encode(public.header.as_bytes())),
        })
    }
}
