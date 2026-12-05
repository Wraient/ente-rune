//! Unwired source-scoped row-checkpoint protocol. The runner owns encrypted index bytes.
use super::{Request, Ticket};

#[derive(Debug, PartialEq, Eq)]
pub struct IndexLease(pub u64);
#[derive(Debug, PartialEq, Eq)]
pub enum IndexState {
    Empty { ticket: Ticket },
    Building { ticket: Ticket },
    Ready { ticket: Ticket, index: IndexLease },
    Retired,
}
#[derive(Debug, PartialEq, Eq)]
pub enum IndexEvent {
    FitPresented,
    Indexed { ticket: Ticket, index: IndexLease },
    TileDemand { ticket: Ticket, request: Request },
    Retire,
}
#[derive(Debug, PartialEq, Eq)]
pub enum IndexEffect {
    BuildIndex(Ticket),
    DecodeFromCheckpoint {
        ticket: Ticket,
        request: Request,
        index_id: u64,
    },
    Cancel(Ticket),
    Release(IndexLease),
}
/// Tile demands before Ready are held by the parent runner, not silently discarded.
/// Building is background, admitted through the same serial codec lane as Fit.
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub fn step(state: &mut IndexState, event: IndexEvent) -> Vec<IndexEffect> {
    use IndexEvent as E;
    use IndexState as S;
    let current = std::mem::replace(state, S::Retired);
    let (next, effects) = match (current, event) {
        (S::Empty { ticket }, E::FitPresented) => (S::Building { ticket }, vec![IndexEffect::BuildIndex(ticket)]),
        (S::Building { ticket: live }, E::Indexed { ticket, index }) if live == ticket => {
            (S::Ready { ticket, index }, vec![])
        }
        (s @ (S::Empty { .. } | S::Building { .. } | S::Ready { .. } | S::Retired), E::Indexed { index, .. }) => {
            (s, vec![IndexEffect::Release(index)])
        }
        (
            S::Ready { ticket: live, index },
            E::TileDemand {
                ticket,
                request: request @ Request::Region { .. },
            },
        ) if live.generation == ticket.generation => {
            let effect = IndexEffect::DecodeFromCheckpoint {
                ticket,
                request,
                index_id: index.0,
            };
            (S::Ready { ticket: live, index }, vec![effect])
        }
        (S::Ready { index, .. }, E::Retire) => (S::Retired, vec![IndexEffect::Release(index)]),
        (S::Building { ticket }, E::Retire) => (S::Retired, vec![IndexEffect::Cancel(ticket)]),
        (S::Empty { .. } | S::Retired, E::Retire) => (S::Retired, vec![]),
        (
            s @ (S::Empty { .. } | S::Building { .. } | S::Ready { .. } | S::Retired),
            E::FitPresented | E::TileDemand { .. },
        ) => (s, vec![]),
    };
    *state = next;
    effects
}
