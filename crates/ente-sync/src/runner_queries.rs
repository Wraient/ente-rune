//! Query plumbing: admit a tagged read, run it on the blocking pool, and publish exactly one
//! answer per admitted request. No per-slot admission state exists: two pages of one album,
//! or two consumers with equal tickets, both complete and the answer echoes its owner and query.
use super::*;
use crate::query::{Query, QueryAnswer, QueryCancel, QueryDone, QueryFailure, QueryOwner, QueryRequest, QueryTicket};
use crate::{MAX_SEARCH_TEXT_BYTES, SearchMatch};

/// Caps a search string on the UTF-8 boundary, for the bounded echo of a refused query.
fn bounded_text(text: &str) -> String {
    let mut end = text.len().min(MAX_SEARCH_TEXT_BYTES);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

/// A refused query is echoed with its caller text bounded, so a terminal `TooLarge` answer
/// in the non-evictable queue cannot retain the oversized paste it refuses.
fn bounded_echo(query: &Query) -> Query {
    match query {
        Query::SearchSuggestions { text } => Query::SearchSuggestions {
            text: bounded_text(text),
        },
        Query::SearchResults { matches, limit, offset } => Query::SearchResults {
            matches: match matches {
                SearchMatch::Text(text) => SearchMatch::Text(bounded_text(text)),
                SearchMatch::Album { id, name } => SearchMatch::Album {
                    id: *id,
                    name: bounded_text(name),
                },
                SearchMatch::Date(date) => SearchMatch::Date(*date),
                SearchMatch::Kind(kind) => SearchMatch::Kind(*kind),
            },
            limit: *limit,
            offset: *offset,
        },
        other => other.clone(),
    }
}

/// Concurrent queries; beyond this the caller gets a retryable `Busy` answer, never a queue.
pub(crate) const MAX_QUERY_TASKS: usize = 16;

impl Runner {
    pub(super) fn start_query(&mut self, request: QueryRequest) {
        let QueryRequest { owner, ticket, query } = request;
        if ticket.generation != self.worker_generation || ticket.attempt == 0 {
            return;
        }
        let oversized = match &query {
            Query::SearchSuggestions { text } => text.len() > MAX_SEARCH_TEXT_BYTES,
            Query::SearchResults { matches, .. } => matches.text_bytes() > MAX_SEARCH_TEXT_BYTES,
            _ => false,
        };
        if oversized {
            self.answer_query(owner, ticket, bounded_echo(&query), Err(QueryFailure::TooLarge));
            return;
        }
        let Some(session) = self.scheduler.session().cloned() else {
            self.answer_query(owner, ticket, query, Err(QueryFailure::LoginRequired));
            return;
        };
        // A finished read releases its permit before the runner joins it; counting unjoined
        // entries too keeps admitted-but-unpublished work within the bound.
        if self.query_tasks.len() >= MAX_QUERY_TASKS {
            self.answer_query(owner, ticket, query, Err(QueryFailure::Busy));
            return;
        }
        // The permit is acquired here and moved into the blocking closure, so capacity is
        // released only when the raw read ends, even if its async wrapper is aborted.
        let Ok(permit) = self.query_permits.clone().try_acquire_owned() else {
            self.answer_query(owner, ticket, query, Err(QueryFailure::Busy));
            return;
        };
        let store = self.store.clone();
        let cancel = QueryCancel::new(self.query_epoch.clone());
        let executed = query.clone();
        let abort = self.queries.spawn(async move {
            // Store I/O and envelope decryption run on the blocking pool, never the async/UI thread.
            let result = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                let result = crate::query::execute(&store, &session, &executed, &cancel);
                // Rechecked inside the blocking read, so the runner's dispatch loop never
                // waits on a store lock when it joins this task.
                recheck_details(&store, &executed, result)
            })
            .await
            .unwrap_or(Err(QueryFailure::Store));
            QueryDone { owner, ticket, result }
        });
        self.query_tasks.insert(abort.id(), (owner, ticket, query));
    }

    pub(super) async fn query_finished(&mut self, done: std::result::Result<(task::Id, QueryDone), JoinError>) {
        let (owner, ticket, query, result) = match done {
            Ok((id, done)) => {
                let Some((_, _, query)) = self.query_tasks.remove(&id) else {
                    return;
                };
                let QueryDone { owner, ticket, result } = done;
                (owner, ticket, query, result)
            }
            Err(error) => {
                let Some((owner, ticket, query)) = self.query_tasks.remove(&error.id()) else {
                    return;
                };
                if error.is_cancelled() {
                    return;
                }
                (owner, ticket, query, Err(QueryFailure::Store))
            }
        };
        self.events.push(Event::QueryAnswer {
            owner,
            ticket,
            query,
            result,
        });
    }

    fn answer_query(
        &self,
        owner: QueryOwner,
        ticket: QueryTicket,
        query: Query,
        result: Result<QueryAnswer, QueryFailure>,
    ) {
        self.events.push(Event::QueryAnswer {
            owner,
            ticket,
            query,
            result,
        });
    }
}

/// Publish-time availability: sync may have marked the file skipped while the read decrypted
/// it, so a details answer is checked against the replica once more before it is published.
/// Runs on the blocking pool only.
pub(super) fn recheck_details(
    store: &Mutex<Store>,
    query: &Query,
    result: Result<QueryAnswer, QueryFailure>,
) -> Result<QueryAnswer, QueryFailure> {
    let Query::FileDetails { file } = query else {
        return result;
    };
    if !matches!(&result, Ok(QueryAnswer::FileDetails(_))) {
        return result;
    }
    match lock(store).is_available(*file) {
        Ok(true) => result,
        Ok(false) => Err(QueryFailure::NotInReplica),
        Err(_) => Err(QueryFailure::Store),
    }
}
