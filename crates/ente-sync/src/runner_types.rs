//! Small types shared by the runner's async control flow.

use crate::{auth::AuthState, auth_execution::Fence, engine::Ticket};
use anyhow::Result;
use std::{path::PathBuf, sync::Arc};
use tokio::{sync::oneshot, task};

pub(super) struct Completed {
    pub(super) ticket: Ticket,
    pub(super) result: Result<Option<Payload>>,
}

pub(super) enum Payload {
    Thumbnail(Vec<u8>),
    Full(PathBuf),
}

pub(super) struct AuthJob {
    pub(super) fence: Arc<Fence>,
    pub(super) abort: task::AbortHandle,
    pub(super) previous: AuthState,
}

/// A running media job. Full downloads run on a blocking worker that `abort` cannot stop;
/// dropping `cancel` signals them instead, and they are always awaited.
pub(super) struct Task {
    pub(super) ticket: Ticket,
    pub(super) abort: task::AbortHandle,
    pub(super) cancel: Option<oneshot::Sender<()>>,
}
