//! Query plumbing: admit a tagged read, run it on the blocking pool, and publish exactly one
//! answer per admitted request. No per-slot admission state exists: two pages of one album,
//! or two consumers with equal tickets, both complete and the answer echoes its query.
use super::*;
use crate::query::{Query, QueryAnswer, QueryCancel, QueryDone, QueryFailure, QueryRequest, QueryTicket};

/// Concurrent queries; beyond this the caller gets a retryable `Busy` answer, never a queue.
pub(crate) const MAX_QUERY_TASKS: usize = 16;

impl Runner {
    pub(super) fn start_query(&mut self, request: QueryRequest) {
        let QueryRequest { ticket, query } = request;
        if ticket.generation != self.worker_generation || ticket.attempt == 0 {
            return;
        }
        let Some(session) = self.scheduler.session().cloned() else {
            self.answer_query(ticket, query, Err(QueryFailure::LoginRequired));
            return;
        };
        // A finished read releases its permit before the runner joins it; counting unjoined
        // entries too keeps admitted-but-unpublished work within the bound.
        if self.query_tasks.len() >= MAX_QUERY_TASKS {
            self.answer_query(ticket, query, Err(QueryFailure::Busy));
            return;
        }
        // The permit is acquired here and moved into the blocking closure, so capacity is
        // released only when the raw read ends, even if its async wrapper is aborted.
        let Ok(permit) = self.query_permits.clone().try_acquire_owned() else {
            self.answer_query(ticket, query, Err(QueryFailure::Busy));
            return;
        };
        let store = self.store.clone();
        let cancel = QueryCancel::new(self.query_epoch.clone());
        let abort = self.queries.spawn(async move {
            // Store I/O and envelope decryption run on the blocking pool, never the async/UI thread.
            let result = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                crate::query::execute(&store, &session, query, &cancel)
            })
            .await
            .unwrap_or(Err(QueryFailure::Store));
            QueryDone { ticket, result }
        });
        self.query_tasks.insert(abort.id(), (ticket, query));
    }

    pub(super) async fn query_finished(&mut self, done: std::result::Result<(task::Id, QueryDone), JoinError>) {
        let (ticket, query, mut result) = match done {
            Ok((id, done)) => {
                let Some((_, query)) = self.query_tasks.remove(&id) else {
                    return;
                };
                (done.ticket, query, done.result)
            }
            Err(error) => {
                let Some((ticket, query)) = self.query_tasks.remove(&error.id()) else {
                    return;
                };
                if error.is_cancelled() {
                    return;
                }
                (ticket, query, Err(QueryFailure::Store))
            }
        };
        // Publish-time availability: sync may have marked the file skipped during decrypt.
        // Run the SQLite read on the blocking pool; the async thread only awaits it.
        if let Query::FileDetails { file } = query
            && matches!(&result, Ok(QueryAnswer::FileDetails(_)))
        {
            let store = self.store.clone();
            result = match tokio::task::spawn_blocking(move || lock(&store).is_available(file)).await {
                Ok(Ok(true)) => result,
                Ok(Ok(false)) => Err(QueryFailure::NotInReplica),
                _ => Err(QueryFailure::Store),
            };
        }
        self.events.push(Event::QueryAnswer { ticket, query, result });
    }

    fn answer_query(&self, ticket: QueryTicket, query: Query, result: Result<QueryAnswer, QueryFailure>) {
        self.events.push(Event::QueryAnswer { ticket, query, result });
    }
}
