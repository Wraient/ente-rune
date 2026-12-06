//! Query plumbing: admit a tagged read, run it on the blocking pool, and publish only the
//! answer the gate still holds (a newer attempt retires an older one).
use super::*;
use crate::query::{Query, QueryAnswer, QueryDone, QueryFailure, QueryRequest, QueryTicket};

pub(crate) const MAX_QUERY_TASKS: usize = 16;

impl Runner {
    pub(super) fn start_query(&mut self, request: QueryRequest) {
        let QueryRequest { ticket, query } = request;
        if !self.query_gate.admit(self.worker_generation, ticket, query) {
            return;
        }
        if self.queries.len() >= MAX_QUERY_TASKS {
            self.answer_query(ticket, query, Err(QueryFailure::Busy));
            return;
        }
        let Some(session) = self.scheduler.session().cloned() else {
            self.answer_query(ticket, query, Err(QueryFailure::LoginRequired));
            return;
        };
        let now = match crate::query::now_micros() {
            Ok(now) => now,
            Err(failure) => {
                self.answer_query(ticket, query, Err(failure));
                return;
            }
        };
        let store = self.store.clone();
        let abort = self.queries.spawn(async move {
            // Store I/O and envelope decryption run on the blocking pool, never the async/UI thread.
            let result = tokio::task::spawn_blocking(move || crate::query::execute(&store, &session, query, now))
                .await
                .unwrap_or_else(|_| Err(QueryFailure::Unavailable("query worker stopped".into())));
            QueryDone { ticket, result }
        });
        self.query_tasks.insert(abort.id(), (ticket, query));
    }

    pub(super) async fn query_finished(&mut self, done: std::result::Result<(task::Id, QueryDone), JoinError>) {
        let done = match done {
            Ok((id, done)) => {
                let Some((_, query)) = self.query_tasks.remove(&id) else {
                    return;
                };
                if !self.query_gate.finish(done.ticket, query) {
                    return;
                }
                done
            }
            Err(error) => {
                let Some((ticket, query)) = self.query_tasks.remove(&error.id()) else {
                    return;
                };
                if error.is_cancelled() || !self.query_gate.finish(ticket, query) {
                    return;
                }
                QueryDone {
                    ticket,
                    result: Err(QueryFailure::Unavailable("query worker stopped".into())),
                }
            }
        };
        self.events.push(Event::QueryAnswer {
            ticket: done.ticket,
            result: done.result,
        });
    }

    /// Terminal answers before/without a worker (login, bound, clock) release the gate slot.
    fn answer_query(
        &mut self,
        ticket: QueryTicket,
        query: Query,
        result: std::result::Result<QueryAnswer, QueryFailure>,
    ) {
        if self.query_gate.finish(ticket, query) {
            self.events.push(Event::QueryAnswer { ticket, result });
        }
    }
}
