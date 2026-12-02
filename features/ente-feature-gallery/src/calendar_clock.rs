//! Gallery date-label refresh policy. Fixed scenes never advance, Unarmed requests the first
//! midnight wake, and Armed re-arms on a new day, a deadline or a wall-clock correction.
//! Frame/power polls carry monotonic time; the calendar supplies the fresh local day and
//! midnight duration. Transitions only return effects: the app executes Rune wakes and
//! forwards date refreshes to the gallery. An obsolete wake after a clock jump is tracked in #23.
#![forbid(unsafe_code)]

use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MidnightState {
    /// `--fixture N`: fixed synthetic calendar, never drifts or schedules midnight wakes.
    Fixed,
    /// Needs a wake timer armed for the next local midnight.
    Unarmed,
    /// Armed on Rune's wake queue until `due_clock` (while `for_day` is current).
    Armed { for_day: jiff::civil::Date, due_clock: f64 },
}

/// What can move the midnight timer: a frame poll. Power wakes and screen unlocks re-check
/// the day at once through the same event: waking changes nothing about the transition, so a
/// second variant would share its arm and mean nothing (the app forwards wakes as `Poll`).
/// Carries Rune's monotonic `clock` so the transition stays pure.
#[derive(Clone, Copy, Debug)]
pub enum MidnightEvent {
    /// A frame ran, or the machine woke / the screen unlocked.
    Poll { clock: f64 },
}

/// What `midnight_step` asks its caller to run.
#[derive(Debug, PartialEq)]
pub enum MidnightEffect {
    /// Refresh the gallery calendar using the sampled wall clock. Fixed scenes omit this.
    RefreshDate,
    /// Arm Rune's wake queue once; its firing drives the next `Poll` check.
    WakeAfter(Duration),
}

/// Stored and fresh midnight deadlines agree within this while wall and logical clocks advance
/// together; a wider gap means the wall clock was corrected (NTP, suspend/resume) and the
/// stored deadline no longer fires at midnight.
const CLOCK_JUMP_TOLERANCE_SECS: f64 = 1.0;

/// Pure midnight transition: next timer state plus the wake effects the caller must run. The
/// fresh calendar day and time to its next midnight arrive as inputs, so deadline changes are
/// testable without a rendered gallery and both callers share one explicit effect contract.
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
fn midnight_step(
    state: &MidnightState,
    event: MidnightEvent,
    today: jiff::civil::Date,
    until_midnight: Option<Duration>,
) -> (MidnightState, Vec<MidnightEffect>) {
    let MidnightEvent::Poll { clock } = event;
    let needs_arm = match *state {
        MidnightState::Fixed => return (*state, Vec::new()),
        MidnightState::Unarmed => true,
        MidnightState::Armed { for_day, due_clock } => {
            if for_day != today || clock >= due_clock {
                true
            } else {
                // Clock-change detection: the stored deadline assumed wall and logical time
                // advance together. When a forward/backward correction moves the wall-based
                // midnight away from it, re-arm from the current wall clock instead of firing
                // late (stale headers on an idle window) or early (a wasted wake).
                until_midnight
                    .is_some_and(|delay| (clock + delay.as_secs_f64() - due_clock).abs() > CLOCK_JUMP_TOLERANCE_SECS)
            }
        }
    };
    match (needs_arm, until_midnight) {
        (true, Some(delay)) => {
            let delay = if delay.is_zero() { Duration::from_secs(1) } else { delay };
            (
                MidnightState::Armed {
                    for_day: today,
                    due_clock: clock + delay.as_secs_f64(),
                },
                vec![MidnightEffect::RefreshDate, MidnightEffect::WakeAfter(delay)],
            )
        }
        (true | false, None) | (false, Some(_)) => (*state, vec![MidnightEffect::RefreshDate]),
    }
}

/// Sample a fresh calendar without changing the gallery before the transition permits it.
/// Fixed scenes return no effects. The caller executes returned refresh and timer effects.
// New State/Event variants must be answered here explicitly, never by a wildcard.
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub fn step(
    state: &MidnightState,
    event: MidnightEvent,
    calendar: &crate::dates::Calendar,
    now: jiff::Timestamp,
) -> (MidnightState, Vec<MidnightEffect>) {
    let mut calendar = calendar.clone();
    calendar.refresh(now);
    midnight_step(state, event, calendar.today(), calendar.until_next_midnight(now))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn midnight_step_arms_rearms_and_leaves_fixed_alone() {
        use jiff::civil::date;

        let today = date(2026, 12, 1);
        let poll = |clock| MidnightEvent::Poll { clock };
        // Unarmed arms once at the next midnight and reports the wake; the caller runs it.
        let (next, fx) = midnight_step(
            &MidnightState::Unarmed,
            poll(100.0),
            today,
            Some(Duration::from_secs(5)),
        );
        assert_eq!(
            (next, fx),
            (
                MidnightState::Armed {
                    for_day: today,
                    due_clock: 105.0
                },
                vec![
                    MidnightEffect::RefreshDate,
                    MidnightEffect::WakeAfter(Duration::from_secs(5))
                ],
            )
        );
        // Armed for the current day stays quiet before its deadline.
        let armed = MidnightState::Armed {
            for_day: today,
            due_clock: 105.0,
        };
        assert_eq!(
            midnight_step(&armed, poll(104.0), today, Some(Duration::from_secs(1))),
            (armed, vec![MidnightEffect::RefreshDate])
        );
        // A new day re-arms; a zero delay falls back to one second, never a busy wake.
        let (next, fx) = midnight_step(&armed, poll(200.0), date(2026, 12, 2), Some(Duration::ZERO));
        assert_eq!(
            (next, fx),
            (
                MidnightState::Armed {
                    for_day: date(2026, 12, 2),
                    due_clock: 201.0,
                },
                vec![
                    MidnightEffect::RefreshDate,
                    MidnightEffect::WakeAfter(Duration::from_secs(1))
                ],
            )
        );
        // Fixed fixture calendars never arm.
        assert_eq!(
            midnight_step(&MidnightState::Fixed, poll(0.0), today, Some(Duration::from_secs(5))),
            (MidnightState::Fixed, Vec::new())
        );
    }

    #[test]
    fn midnight_step_rearms_when_the_wall_clock_jumps_on_the_same_day() {
        use jiff::civil::date;

        let today = date(2026, 12, 1);
        // Armed at logical 100 for a midnight 24h out.
        let armed = MidnightState::Armed {
            for_day: today,
            due_clock: 86_500.0,
        };
        // Sub-second drift is not a jump: stays quiet.
        assert_eq!(
            midnight_step(
                &armed,
                MidnightEvent::Poll { clock: 200.0 },
                today,
                Some(Duration::from_secs_f64(86_299.7)),
            ),
            (armed, vec![MidnightEffect::RefreshDate])
        );
        // The wall jumps forward an hour on the same day (NTP/suspend): the fresh deadline
        // is an hour earlier than stored, so re-arm from the current wall clock instead of
        // firing an hour after midnight.
        assert_eq!(
            midnight_step(
                &armed,
                MidnightEvent::Poll { clock: 200.0 },
                today,
                Some(Duration::from_secs(82_700)),
            ),
            (
                MidnightState::Armed {
                    for_day: today,
                    due_clock: 82_900.0,
                },
                vec![
                    MidnightEffect::RefreshDate,
                    MidnightEffect::WakeAfter(Duration::from_secs(82_700))
                ],
            )
        );
        // A backward jump re-arms later by the same rule (a wake/resume re-checks at once).
        assert_eq!(
            midnight_step(
                &armed,
                MidnightEvent::Poll { clock: 200.0 },
                today,
                Some(Duration::from_secs(90_000)),
            ),
            (
                MidnightState::Armed {
                    for_day: today,
                    due_clock: 90_200.0,
                },
                vec![
                    MidnightEffect::RefreshDate,
                    MidnightEffect::WakeAfter(Duration::from_secs(90_000))
                ],
            )
        );
        // No readable midnight (DST gap): keep the stored state and arm nothing.
        assert_eq!(
            midnight_step(
                &MidnightState::Unarmed,
                MidnightEvent::Poll { clock: 200.0 },
                today,
                None,
            ),
            (MidnightState::Unarmed, vec![MidnightEffect::RefreshDate])
        );
        assert_eq!(
            midnight_step(&armed, MidnightEvent::Poll { clock: 200.0 }, today, None,),
            (armed, vec![MidnightEffect::RefreshDate])
        );
    }
}
