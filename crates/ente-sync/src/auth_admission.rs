//! Identity admission is separate from execution. Every observed valid-generation
//! request consumes its identity, even if capacity/protocol admission later refuses it.
use crate::AuthTicket;
pub(crate) enum AdmissionState {
    Initial,
    Seen(AuthTicket),
}
pub(crate) enum AdmissionEvent {
    Request(AuthTicket),
}
pub(crate) enum AdmissionEffect {
    Proceed,
    Stale,
}
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub(crate) fn step(state: &mut AdmissionState, event: AdmissionEvent) -> Vec<AdmissionEffect> {
    match (&*state, event) {
        (AdmissionState::Initial, AdmissionEvent::Request(ticket)) => {
            *state = AdmissionState::Seen(ticket);
            vec![AdmissionEffect::Proceed]
        }
        (AdmissionState::Seen(current), AdmissionEvent::Request(ticket)) => {
            if ticket.attempt > current.attempt {
                *state = AdmissionState::Seen(ticket);
                vec![AdmissionEffect::Proceed]
            } else {
                vec![AdmissionEffect::Stale]
            }
        }
    }
}
