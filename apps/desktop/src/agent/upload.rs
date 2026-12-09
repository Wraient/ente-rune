//! Upload-specific agent support (slice U5): the `drop_files` verb and the
//! `state_summary` upload section. Kept out of `driver.rs`/`protocol.rs`,
//! which sit at the 800-line file cap.

use std::path::PathBuf;

use ente_feature_upload::{FileUiState, UploadFileUi, UploadUiState};
use ente_sync::MAX_UPLOAD_FILES;

use super::driver::Driver;

/// Inject a window file drop with the given paths. Goes through Rune's real
/// drop route (`on_drop_files` → `upload_shell::dropped` →
/// `UploadUiEvent::FilesDropped`), the same path a user drag takes; the
/// shell has no open album, so the drop lands in the collection selector.
pub(super) fn cmd_drop_files(driver: &mut Driver, spec: &serde_json::Value) -> Result<serde_json::Value, String> {
    let raw = spec
        .get("paths")
        .and_then(|p| p.as_array())
        .ok_or("drop_files needs a \"paths\" array")?;
    if raw.is_empty() || raw.len() > MAX_UPLOAD_FILES {
        return Err(format!("drop_files needs 1..={MAX_UPLOAD_FILES} paths"));
    }
    let mut paths = Vec::with_capacity(raw.len());
    for path in raw {
        let path = path
            .as_str()
            .filter(|p| !p.is_empty())
            .ok_or("drop_files paths must be non-empty strings")?;
        paths.push(PathBuf::from(path));
    }
    driver.rt.drop_files(paths.clone(), None);
    driver.pump();
    driver.pump();
    Ok(serde_json::json!({"dropped": paths.len()}))
}

/// Upload session summary for `expect.state`: variant names, ids and counts
/// only — never paths (filenames are private) and no payloads beyond variant
/// names.
pub(super) fn summary(state: &UploadUiState) -> serde_json::Value {
    let (name, session, collection, sources, files) = match state {
        UploadUiState::Idle { .. } => ("Idle", None, None, 0, Vec::new()),
        UploadUiState::ChoosingCollection { sources, .. } => {
            ("ChoosingCollection", None, None, sources.len(), Vec::new())
        }
        UploadUiState::Uploading {
            session,
            collection,
            files,
            ..
        } => (
            "Uploading",
            Some(session.get()),
            Some(*collection),
            0,
            session_files(files),
        ),
        UploadUiState::ConfirmingStop {
            session,
            collection,
            files,
            ..
        } => (
            "ConfirmingStop",
            Some(session.get()),
            Some(*collection),
            0,
            session_files(files),
        ),
        UploadUiState::Cancelling {
            session,
            collection,
            files,
            ..
        } => (
            "Cancelling",
            Some(session.get()),
            Some(*collection),
            0,
            session_files(files),
        ),
        UploadUiState::Done {
            session,
            collection,
            files,
            ..
        } => ("Done", Some(session.get()), Some(*collection), 0, session_files(files)),
    };
    serde_json::json!({
        "state": name, "session": session, "collection": collection,
        "sources": sources, "files": files,
    })
}

fn session_files(files: &[UploadFileUi]) -> Vec<serde_json::Value> {
    files.iter().map(file_json).collect()
}

fn file_json(file: &UploadFileUi) -> serde_json::Value {
    let mut json = serde_json::json!({"job": file.job.get()});
    match &file.state {
        FileUiState::Pending => json["state"] = "Pending".into(),
        FileUiState::Uploading { stage, done, total } => {
            json["state"] = "Uploading".into();
            json["stage"] = stage_name(*stage).into();
            json["done"] = (*done).into();
            json["total"] = (*total).into();
        }
        FileUiState::Finished { outcome } => {
            json["state"] = "Finished".into();
            json["outcome"] = outcome_name(*outcome).into();
        }
        FileUiState::Failed { reason } => {
            json["state"] = "Failed".into();
            json["reason"] = format!("{reason:?}").into();
        }
        FileUiState::Skipped { reason } => {
            json["state"] = "Skipped".into();
            json["reason"] = format!("{reason:?}").into();
        }
        FileUiState::Refused { reason } => {
            json["state"] = "Refused".into();
            json["reason"] = refusal_name(*reason).into();
        }
        FileUiState::Cancelled => json["state"] = "Cancelled".into(),
        FileUiState::Unresolved { reason } => {
            json["state"] = "Unresolved".into();
            json["reason"] = format!("{reason:?}").into();
        }
        FileUiState::Exhausted => json["state"] = "Exhausted".into(),
    }
    json
}

fn stage_name(stage: ente_upload::Stage) -> &'static str {
    use ente_upload::Stage as S;
    match stage {
        S::Read => "Read",
        S::Hash => "Hash",
        S::Dedupe => "Dedupe",
        S::Metadata => "Metadata",
        S::Thumbnail => "Thumbnail",
        S::Encrypt => "Encrypt",
        S::UploadUrls => "UploadUrls",
        S::Put => "Put",
        S::Finalize => "Finalize",
        S::LinkExisting { .. } => "LinkExisting",
    }
}

fn outcome_name(outcome: ente_upload::Outcome) -> &'static str {
    use ente_upload::Outcome as O;
    match outcome {
        O::Uploaded(_) => "Uploaded",
        O::AlreadyPresent(_) => "AlreadyPresent",
        O::AddedToCollection(_) => "AddedToCollection",
    }
}

fn refusal_name(reason: ente_sync::UploadRefusal) -> &'static str {
    use ente_sync::UploadRefusal as R;
    match reason {
        R::Closed => "Closed",
        R::TooManyFiles { .. } => "TooManyFiles",
        R::UnknownSession => "UnknownSession",
    }
}
