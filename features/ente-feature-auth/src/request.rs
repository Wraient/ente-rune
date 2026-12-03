//! Requests the view queues for the app shell (`docs/design/auth.md` §3, wiring contract).
//!
//! Input callbacks never touch the engine: `screen::run_effects` moves a secret out of its
//! [`Secret`](crate::Secret) buffer into the request at queue time, then `ClearSecrets` wipes
//! the now-empty buffer. The shell drains the queue on its next frame and sends each request
//! through the one engine it owns. `AuthRequest` has no `Debug` because `AuthCommand` may carry
//! credentials.

use ente_sync::AuthCommand;

use crate::machine::Attempt;

/// Absolute bound the shell puts on every auth request. The worker enforces it, so a Busy or
/// resend `Sending` always receives one tagged terminal answer (`docs/design/auth.md` §3.2).
pub const AUTH_REQUEST_DEADLINE_SECS: u64 = 45;

/// One shell action produced by the auth machine's effects.
pub enum AuthRequest {
    /// Tagged engine request; the shell supplies the worker generation and absolute deadline.
    Auth {
        attempt: Attempt,
        deadline_secs: u64,
        command: AuthCommand,
    },
    /// Fence a losing passkey attempt before cancelling it.
    Retire {
        attempt: Attempt,
    },
    /// Legacy untagged logout; `AuthChanged` is its answer.
    Logout,
    /// System-browser handoff for a passkey challenge.
    OpenBrowser {
        url: String,
    },
    /// Replace the shell's one-shot resend cooldown, correlated by `timer`.
    ArmResendCooldown {
        timer: Attempt,
        secs: u64,
    },
    DisarmResendCooldown,
    /// Fatal boot failure: restart the engine (the shell enters `Booting` on the answer).
    RestartEngine,
}
