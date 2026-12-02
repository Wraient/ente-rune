//! Request admission is separate from execution: a refused request still consumes its
//! identity. The fence owns execution phase; this total machine owns replay rejection.
use crate::AuthTicket;
pub(crate) enum AdmissionState {
    Initial,
    Accepted(AuthTicket),
    Refused(AuthTicket),
}
pub(crate) enum AdmissionEvent {
    Request(AuthTicket),
    Refuse,
}
pub(crate) enum AdmissionEffect {
    Proceed,
    Stale,
}
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub(crate) fn step(state: &mut AdmissionState, event: AdmissionEvent) -> Vec<AdmissionEffect> {
    match (&*state, event) {
        (AdmissionState::Initial, AdmissionEvent::Request(ticket)) => {
            *state = AdmissionState::Accepted(ticket);
            vec![AdmissionEffect::Proceed]
        }
        (AdmissionState::Accepted(current) | AdmissionState::Refused(current), AdmissionEvent::Request(ticket)) => {
            if ticket.attempt > current.attempt {
                *state = AdmissionState::Accepted(ticket);
                vec![AdmissionEffect::Proceed]
            } else {
                vec![AdmissionEffect::Stale]
            }
        }
        (AdmissionState::Accepted(ticket) | AdmissionState::Refused(ticket), AdmissionEvent::Refuse) => {
            *state = AdmissionState::Refused(*ticket);
            vec![]
        }
        (AdmissionState::Initial, AdmissionEvent::Refuse) => vec![],
    }
}
