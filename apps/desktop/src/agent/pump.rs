//! Settled-frame pumping for discrete act commands (`driver.rs` is at the
//! 800-line cap, so the loop lives here beside it, as `upload.rs` does).

use std::time::{Duration, Instant};

use super::driver::{Driver, IDLE_QUIET_FRAMES, VIRTUAL_DT};
use crate::Section;

/// Pump until the showing section is settled, bounded; `Err` on exhaust.
///
/// A tap used to pump a fixed two frames. Async engine answers — a screen's
/// first page query is sent on the tap's own frame — land on the blocking
/// pool and need a later poll to drain, so a fixed budget could reply while
/// the screen still showed its loading skeleton, and the no-pump snapshot
/// commands (`state`, `tree`) then reported that `Loading` forever: the
/// real-account Trash screen never finished loading under tap-then-`state`
/// polling, while pumped `wait`s saw it ready one frame in. The windowed app
/// is unaffected (the engine waker wakes its UI); the driver settles here
/// instead, with `cmd_wait`'s pacing so engine threads get wall time.
///
/// Quiet frames alone are not the settle condition: five quiet frames can
/// pass while a slow page query is still in flight (nothing changed, so the
/// poll rests). The section must also report settled (`wiring`'s rule: page
/// in, nothing pending), so a lost or slow answer keeps pumping until it
/// lands or the budget fails the command loudly instead of replying `ok`
/// over a screen that is still loading. A section that settles while frames
/// keep changing (playing video) returns on the settled count alone.
pub(super) fn pump_settled(driver: &mut Driver) -> Result<(), String> {
    const SETTLED_PUMPS: u64 = 30;
    // The only bound is this absolute wall deadline, never reset by frame
    // activity: past the fast-spin threshold the loop polls paced (below)
    // until it expires, so a slow answer still lands while a stalled backend
    // fails the act command (loudly) instead of holding the driver hostage.
    const MAX_WALL: Duration = Duration::from_secs(30);
    let started = Instant::now();
    let mut pumped = 0u64;
    while started.elapsed() <= MAX_WALL {
        driver.pump();
        pumped += 1;
        // A locked gate awaits the user, not the engine (it admits no page
        // loads), so acts there settle without the section rule.
        let gate_awaits_user = driver.rt.state.section == Section::Hidden
            && matches!(
                driver.rt.state.hidden.gate,
                ente_feature_hidden::HiddenGateState::Locked { .. }
                    | ente_feature_hidden::HiddenGateState::Prompting { .. }
            );
        if (gate_awaits_user || crate::wiring::section_settled(&driver.rt.state))
            && (driver.quiet_streak >= IDLE_QUIET_FRAMES || pumped >= SETTLED_PUMPS)
        {
            return Ok(());
        }
        if driver.real_clock {
            // Pace to the 60 Hz wall grid, as `cmd_wait` does.
            let target = started + Duration::from_secs_f64(pumped as f64 * VIRTUAL_DT);
            let now = Instant::now();
            if target > now {
                std::thread::sleep(target - now);
            }
        } else {
            if pumped.is_multiple_of(16) {
                std::thread::yield_now();
            }
            // Past the fast spin, poll paced like `cmd_wait`'s virtual arm:
            // engine threads get wall time and virtual frames stay cheap.
            if pumped >= 120 {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
    Err("act did not settle: showing section still unsettled at the settle deadline".into())
}
