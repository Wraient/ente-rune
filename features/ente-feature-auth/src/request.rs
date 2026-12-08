//! Requests the view queues for the app shell (`docs/design/auth.md` §3, wiring contract).
//!
//! Input callbacks never touch the engine: `effects::run_effects` moves a secret out of its
//! [`Secret`](crate::Secret) buffer into the request at queue time, then `ClearSecrets` wipes
//! the now-empty buffer. The shell drains the queue on its next frame and sends each request
//! through the one engine it owns. `AuthRequest` has no `Debug` because `AuthCommand` may
//! carry credentials.

use ente_sync::AuthCommand;
use ente_sync::auth::PasskeyUrl;

use crate::machine::Attempt;

/// Absolute bound the shell puts on every auth request. The worker enforces it until a
/// session save enters `Committing`; an entered save then owns the sole terminal answer and
/// runs to completion (`docs/design/auth-execution.md`). A Busy or resend `Sending` still
/// receives exactly one tagged answer (`docs/design/auth.md` §3.2).
pub const AUTH_REQUEST_DEADLINE_SECS: u64 = 45;

/// One shell action produced by the auth machine's effects.
pub enum AuthRequest {
    /// Tagged engine request; the shell supplies the worker generation and absolute deadline.
    Auth {
        attempt: Attempt,
        deadline_secs: u64,
        command: AuthCommand,
    },
    /// Open the accounts passkey URL in the system browser (shell boundary).
    OpenBrowser {
        url: PasskeyUrl,
    },
    /// Fence one passkey poll attempt (`Command::RetireAuth`); fire-and-forget,
    /// with no answer of its own.
    RetirePasskey {
        attempt: Attempt,
    },
    /// Replace the shell's one-shot resend cooldown, correlated by `timer`.
    ArmResendCooldown {
        timer: Attempt,
        secs: u64,
    },
    DisarmResendCooldown,
    /// Legacy untagged logout; `AuthChanged` is its answer.
    Logout,
    /// Fatal boot failure: restart the engine (the shell re-enters `Booting`).
    RestartEngine,
    /// An effect this build cannot send while its screen is a placeholder. The shell answers
    /// the attempt with the terminal `Unsupported` error so the form never stays busy.
    Unsupported {
        attempt: Attempt,
    },
}
