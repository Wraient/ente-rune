//! Pure transition `step` (`docs/design/auth.md` §3.1, total matrix §3.1.1).
//!
//! `step` dispatches per state; each state module writes out every `AuthEvent` variant:
//! active transitions first, then or-pattern arms listing the ignored variants (no change,
//! no effects, not even `Redraw`, so idle stays at zero frames). Stale completions fall
//! through their guarded arms into those no-op arms. Ignored OS deep links additionally
//! discard only their deep-link payload, without a redraw.

mod busy;
mod login;
mod password_reset;
mod second;
mod session;

use crate::error::{AuthError, AuthErrorKind};
use crate::machine::{
    Attempt, AuthEffect, AuthEvent, AuthState, Field, FlowPurpose, FormSnapshot, IdleResend, RecoveryKind,
    SecondFactorOptions, SignedInSession,
};

/// 3s resend cooldown (`web/packages/accounts/pages/verify.tsx:144-149`).
pub(super) const RESEND_COOLDOWN_SECS: u64 = 3;

/// Wrong-code attempts that bump the `EmailCode.wrong` counter shown beside the field
/// (`docs/design/auth.md` §3.4, `wrong + 1` on `IncorrectEmailCode` only).
pub(super) const fn bumps_wrong(kind: AuthErrorKind) -> bool {
    matches!(kind, AuthErrorKind::IncorrectEmailCode)
}

/// Transition the machine and return the shell effects. See `docs/design/auth.md` §3.1.
#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub fn step(state: &mut AuthState, event: AuthEvent) -> Vec<AuthEffect> {
    let deep_link = matches!(event, AuthEvent::PasskeyDeepLinkArrived);
    let poll_before = match state {
        AuthState::PasskeyWaiting {
            phase: crate::machine::PasskeyPhase::Checking { attempt, .. },
            ..
        } => Some(*attempt),
        AuthState::Booting
        | AuthState::Email(_)
        | AuthState::EmailCode { .. }
        | AuthState::Password { .. }
        | AuthState::SecondFactor(_)
        | AuthState::PasskeyWaiting { .. }
        | AuthState::Recovery { .. }
        | AuthState::ChangePassword { .. }
        | AuthState::RecoveryHelp { .. }
        | AuthState::Busy { .. }
        | AuthState::Failed { .. }
        | AuthState::SignedIn(_)
        | AuthState::SigningOutConfirm(_)
        | AuthState::SigningOutInProgress(_)
        | AuthState::SignOutNotAdmitted(_)
        | AuthState::SignOutFailed
        | AuthState::BootFailed { .. } => None,
    };
    let (next, mut fx) = match (&*state, event) {
        (AuthState::Booting, event) => login::booting(event),
        (AuthState::Email(field), event) => login::email(field, event),
        (
            AuthState::EmailCode {
                email,
                purpose,
                resend,
                wrong,
            },
            event,
        ) => login::email_code(email, *purpose, *resend, *wrong, event),
        (AuthState::Password { email }, event) => login::password(email, &event),
        (AuthState::SecondFactor(opts), event) => second::second_factor(opts, &event),
        (AuthState::PasskeyWaiting { prior, phase }, event) => second::passkey_waiting(prior, *phase, event),
        (AuthState::Recovery { email, kind, origin }, event) => second::recovery(email, *kind, origin, &event),
        (AuthState::ChangePassword { email, session }, event) => {
            password_reset::change_password(email, *session, &event)
        }
        (AuthState::RecoveryHelp { kind, return_to }, event) => second::recovery_help(*kind, return_to, &event),
        (AuthState::Busy { attempt, return_to }, event) => busy::busy(*attempt, return_to, event),
        (AuthState::Failed { return_to, .. }, event @ AuthEvent::PasskeyDeepLinkArrived)
            if matches!(return_to.as_ref(), FormSnapshot::PasskeyWaiting { .. }) =>
        {
            // A finish link on an error over the waiting form re-checks.
            if let AuthState::PasskeyWaiting { prior, phase } = restore(return_to).0 {
                second::passkey_waiting(&prior, phase, event)
            } else {
                (restore(return_to).0, vec![AuthEffect::DropDeepLink])
            }
        }
        (AuthState::Failed { error, return_to }, event) => busy::failed(error, return_to, &event),
        (AuthState::SignedIn(session), event) => session::signed_in(*session, &event),
        (AuthState::SigningOutConfirm(session), event) => session::signing_out_confirm(*session, &event),
        (AuthState::SigningOutInProgress(start), event) => session::signing_out_in_progress(*start, &event),
        (AuthState::SignOutNotAdmitted(session), event) => session::sign_out_not_admitted(*session, &event),
        (AuthState::SignOutFailed, event) => session::sign_out_failed(&event),
        (AuthState::BootFailed { error }, event) => session::boot_failed(error, &event),
    };
    if deep_link && fx.is_empty() {
        fx.push(AuthEffect::DropDeepLink);
    }
    if let Some(attempt) = poll_before
        && !matches!(&next, AuthState::PasskeyWaiting { phase: crate::machine::PasskeyPhase::Checking { attempt: active, .. }, .. } if *active == attempt)
    {
        // Retirement precedes secret clearing, browser opens and follow-up commands.
        fx.insert(0, AuthEffect::RetirePasskeyPoll { attempt });
    }
    *state = next;
    fx
}

/// Terminal transition for a dead engine worker, from any state: the worker that
/// owned every in-flight attempt has exited (the `?` paths out of
/// `crates/ente-sync/src/runner.rs::run`, reported as `Event::Error { operation: Engine }`
/// before the thread ends). A dead worker cannot execute Retry; restart is required.
/// The wiring runner bounds all live commands with attempt-tagged absolute deadlines.
/// The only action restarts the engine; resume then replays into `Booting`. The cooldown
/// disarm is unconditional: the abandoned flow may hold the shell's resend timer, and a
/// shell-side disarm with nothing armed is a no-op.
///
/// Also used for a boot-time start failure (`AlreadyRunning`): the profile is owned by
/// another instance, so no in-flow retry can fix it either.
pub(super) fn engine_dead(error: &AuthError) -> (AuthState, Vec<AuthEffect>) {
    (
        AuthState::BootFailed { error: error.clone() },
        vec![
            AuthEffect::DisarmResendCooldown,
            AuthEffect::ClearSecrets,
            AuthEffect::Redraw,
        ],
    )
}

/// Fresh `Email` screen effects: buffers cleared, cooldown disarmed when the abandoned
/// screen held one, focus back on the email field.
pub(super) fn fresh_email_effects(return_to: &FormSnapshot) -> Vec<AuthEffect> {
    let mut fx = vec![
        AuthEffect::ClearSecrets,
        AuthEffect::Redraw,
        AuthEffect::Focus(Field::Email),
    ];
    if matches!(return_to, FormSnapshot::EmailCode { .. }) {
        fx.insert(1, AuthEffect::DisarmResendCooldown);
    }
    fx
}

/// `SignedIn` every pre-`SignedIn` state jumps to when a resumed session arrives late
/// (resume wins over any login screen, `docs/design/auth.md` §3.1).
pub(super) fn resumed_signed_in(user_id: i64, disarm: bool) -> (AuthState, Vec<AuthEffect>) {
    let mut fx = vec![AuthEffect::ClearSecrets];
    if disarm {
        fx.push(AuthEffect::DisarmResendCooldown);
    }
    fx.push(AuthEffect::Redraw);
    (
        AuthState::SignedIn(SignedInSession {
            user_id,
            resumed: true,
            storage: None,
        }),
        fx,
    )
}

/// Restore a stored form after `Retry` / `Back` / `DismissHelp`, plus the focus target
/// for its primary field when the restored screen has one (`PasskeyWaiting` and a
/// code-less `SecondFactor` take none).
pub(super) fn restore(snapshot: &FormSnapshot) -> (AuthState, Option<Field>) {
    match snapshot {
        FormSnapshot::Email(field) => (AuthState::Email(field.clone()), Some(Field::Email)),
        FormSnapshot::EmailCode {
            email,
            purpose,
            resend,
            wrong,
        } => (
            AuthState::EmailCode {
                email: email.clone(),
                purpose: *purpose,
                resend: resend.to_phase(),
                wrong: *wrong,
            },
            Some(Field::Code),
        ),
        FormSnapshot::Password { email } => (AuthState::Password { email: email.clone() }, Some(Field::Password)),
        FormSnapshot::SecondFactor(opts) => (
            AuthState::SecondFactor(opts.clone()),
            opts.factors.accepts_code().then_some(Field::Code),
        ),
        FormSnapshot::PasskeyWaiting { prior, phase } => (
            AuthState::PasskeyWaiting {
                prior: prior.clone(),
                phase: match phase {
                    crate::machine::PasskeyPhase::Stalled => crate::machine::PasskeyPhase::Stalled,
                    crate::machine::PasskeyPhase::Waiting | crate::machine::PasskeyPhase::Checking { .. } => {
                        crate::machine::PasskeyPhase::Waiting
                    }
                },
            },
            None,
        ),
        FormSnapshot::Recovery { email, kind, origin } => (
            AuthState::Recovery {
                email: email.clone(),
                kind: *kind,
                origin: origin.clone(),
            },
            Some(Field::RecoveryKey),
        ),
        FormSnapshot::ChangePassword { email, session } => (
            AuthState::ChangePassword {
                email: email.clone(),
                session: *session,
            },
            Some(Field::NewPassword),
        ),
    }
}

/// Apply one `ResendTick` to a stored form: a matching cooldown becomes `Ready`, anything
/// else is untouched (`None` = stale tick, no change and no effects).
pub(super) fn tick_snapshot(snapshot: &FormSnapshot, timer: Attempt) -> Option<FormSnapshot> {
    let FormSnapshot::EmailCode {
        email,
        purpose,
        resend: IdleResend::Cooldown { timer: armed },
        wrong,
    } = snapshot
    else {
        return None;
    };
    if *armed != timer {
        return None;
    }
    Some(FormSnapshot::EmailCode {
        email: email.clone(),
        purpose: *purpose,
        resend: IdleResend::Ready,
        wrong: *wrong,
    })
}

/// Destination for an attempt-matched `EngineAuthChanged`, shared by `Busy` and
/// `PasskeyWaiting(Checking)` (`docs/design/auth.md` §3.1). `Password` is only a valid
/// destination for the login purpose: while recovering an account the engine never
/// challenges for a password, so that answer fails closed into `Failed(Transient)`.
pub(super) fn arrival(from: &FormSnapshot, engine: &crate::machine::EngineAuthState) -> (AuthState, Vec<AuthEffect>) {
    use crate::machine::EngineAuthState as Engine;
    let mut fx = Vec::new();
    // reason: the email-code screen owns the shell's resend timer; any answer that drops
    // an armed cooldown without its matching tick disarms it, whatever screen answers.
    // (`Ready`/`Failed` hold no timer, so they disarm nothing.)
    if matches!(
        from,
        FormSnapshot::EmailCode {
            resend: IdleResend::Cooldown { .. },
            ..
        }
    ) {
        fx.push(AuthEffect::DisarmResendCooldown);
    }
    let next = match engine {
        Engine::SignedOut => AuthState::Failed {
            error: crate::error::AuthError::new(AuthErrorKind::SaveFailed),
            return_to: Box::new(FormSnapshot::Email(crate::machine::EmailField::empty())),
        },
        Engine::EmailCode { email, purpose } => {
            // A login `SubmitPassword` never yields an email-code challenge (the
            // SRP path verifies inline), so an email-code answer to a password
            // snapshot is the recovery OTT leg
            // (`web/packages/accounts/pages/recover.tsx:42-47` at ente
            // `82415ed`): the purpose is recovery, not login.
            let purpose = match (from, purpose) {
                (FormSnapshot::Password { .. }, FlowPurpose::Login) => FlowPurpose::AccountRecovery,
                (_, purpose) => *purpose,
            };
            fx.push(AuthEffect::Focus(Field::Code));
            AuthState::EmailCode {
                email: email.clone(),
                purpose,
                resend: crate::machine::ResendPhase::Ready,
                wrong: 0,
            }
        }
        Engine::Password { email } if snapshot_is_login(from) => {
            fx.push(AuthEffect::Focus(Field::Password));
            AuthState::Password { email: email.clone() }
        }
        Engine::Password { .. } if continues_account_recovery(from) => {
            // Recovery verified the identity (OTT, then optional 2FA), so the
            // held response is ready: a password challenge here carries no
            // password step (`recover.tsx:34-58`; `docs/design/auth.md` §2.1).
            // A second-factor removal inside account recovery also returns the
            // password step (no KEK); the flow stays in account recovery and
            // asks for the account key instead of dropping to `Failed`.
            fx.push(AuthEffect::Focus(Field::RecoveryKey));
            AuthState::Recovery {
                email: from.email().into(),
                kind: RecoveryKind::Account,
                origin: recovery_origin(from),
            }
        }
        Engine::Password { .. } => {
            return failed_transient(from);
        }
        Engine::SecondFactor(opts) => {
            if opts.factors.accepts_code() {
                fx.push(AuthEffect::Focus(Field::Code));
                AuthState::SecondFactor(opts.clone())
            } else {
                // Passkey-only auto-enters the waiting screen and opens the system
                // browser (`second-factor-choice.ts:45-59` routes a single-factor
                // account straight to its factor; `services/passkey.ts:52-63` opens
                // it). `PasskeyOnly` always carries its URL by construction.
                match opts.factors.passkey_target() {
                    // reason: `PasskeyOnly { url }` is the only non-accepting-code
                    // shape, so the target always exists; `None` would be a broken
                    // invariant, settled as a protocol failure below.
                    Some(url) => {
                        fx.push(AuthEffect::OpenBrowser { url: url.clone() });
                        fx.push(AuthEffect::ClearSecrets);
                        AuthState::PasskeyWaiting {
                            prior: opts.clone(),
                            phase: crate::machine::PasskeyPhase::Waiting,
                        }
                    }
                    None => return failed_transient(from),
                }
            }
        }
        // Official web/packages/accounts/pages/recover.tsx:37-59 also admits direct recovery via OTT verification.
        Engine::AccountRecoveryReady { email } => {
            fx.push(AuthEffect::Focus(Field::RecoveryKey));
            AuthState::Recovery {
                email: email.clone(),
                kind: RecoveryKind::Account,
                origin: recovery_origin(from),
            }
        }
        // Account recovery signs in, then the official app routes to
        // `/change-password?op=reset` (`web/packages/accounts/pages/recover.tsx:71` at ente
        // `82415ed`): hold the app on the reset form until the new password is stored. A
        // resumed session still wins over every login screen.
        Engine::SignedIn {
            user_id,
            resumed: false,
        } if matches!(
            from,
            FormSnapshot::Recovery {
                kind: RecoveryKind::Account,
                ..
            }
        ) =>
        {
            fx.push(AuthEffect::ClearSecrets);
            fx.push(AuthEffect::Redraw);
            fx.push(AuthEffect::Focus(Field::NewPassword));
            AuthState::ChangePassword {
                email: from.email().into(),
                session: SignedInSession {
                    user_id: *user_id,
                    resumed: false,
                    storage: None,
                },
            }
        }
        Engine::SignedIn { user_id, resumed } => {
            fx.push(AuthEffect::ClearSecrets);
            AuthState::SignedIn(SignedInSession {
                user_id: *user_id,
                resumed: *resumed,
                storage: None,
            })
        }
        Engine::SignOutFailed => {
            return failed_transient(from);
        }
    };
    // A key kept for correction must not outlive the form; every exit but
    // `SignedIn`, the early exits, and a retryable `Failed` wipes it.
    let stays_on_recovery_form = matches!(&next, AuthState::Recovery { .. })
        || matches!(&next, AuthState::Failed { return_to, .. } if matches!(return_to.as_ref(), FormSnapshot::Recovery { .. }));
    if matches!(from, FormSnapshot::Recovery { .. })
        && !stays_on_recovery_form
        && !fx.contains(&AuthEffect::ClearSecrets)
    {
        fx.push(AuthEffect::ClearSecrets);
    }
    // A TOTP code kept in the view for correction (#65) must not outlive the
    // second-factor stage; `SignedIn` and the passkey-only failure already clear, and
    // the early exits above clear through `failed_transient` / fresh-email effects.
    if matches!(from, FormSnapshot::SecondFactor(_))
        && !matches!(next, AuthState::SecondFactor(_))
        && !fx.contains(&AuthEffect::ClearSecrets)
    {
        fx.push(AuthEffect::ClearSecrets);
    }
    fx.push(AuthEffect::Redraw);
    (next, fx)
}

/// Whether an engine `Password` challenge is legitimate from `from`
/// (`docs/design/auth.md` §3.1: only where the flow purpose is login). `Email` and
/// `Password` snapshots predate any purpose, so they count as login; an
/// `EmailCode`/`SecondFactor`/`PasskeyWaiting` snapshot carries its own purpose.
/// Recovery snapshots decide by kind and origin: account recovery restores the session
/// without a password step, so a password challenge there is always a protocol
/// violation; two-factor recovery may legitimately continue at the password step only
/// when no key-encryption key is held yet — the email-code path (`origin: Email`, §2.1)
/// or a login-purpose second factor.
fn snapshot_is_login(from: &FormSnapshot) -> bool {
    match from {
        FormSnapshot::Email(_) | FormSnapshot::Password { .. } => true,
        // reason: a reset form only answers the change-password command, never a login
        // challenge.
        FormSnapshot::ChangePassword { .. } => false,
        FormSnapshot::Recovery { kind, origin, .. } => match kind {
            crate::machine::RecoveryKind::Account => false,
            crate::machine::RecoveryKind::TwoFactor(_) => match origin {
                crate::machine::RecoveryOrigin::Email(_) => true,
                crate::machine::RecoveryOrigin::SecondFactor(opts)
                | crate::machine::RecoveryOrigin::PasskeyWaiting { prior: opts, .. } => {
                    matches!(opts.purpose, FlowPurpose::Login)
                }
                // reason: two-factor recovery never starts at the password screen.
                crate::machine::RecoveryOrigin::Password { .. } => false,
            },
        },
        FormSnapshot::EmailCode { purpose, .. } => matches!(purpose, FlowPurpose::Login),
        FormSnapshot::SecondFactor(opts) | FormSnapshot::PasskeyWaiting { prior: opts, .. } => {
            matches!(opts.purpose, FlowPurpose::Login)
        }
    }
}

/// Whether a `Password` challenge continues account recovery: the OTT leg
/// (`EmailCode(AccountRecovery)`), a recovery-purpose second factor, or the
/// second-factor removal inside that flow (`Recovery(TwoFactor, origin ...)`).
fn continues_account_recovery(from: &FormSnapshot) -> bool {
    match from {
        FormSnapshot::EmailCode {
            purpose: FlowPurpose::AccountRecovery,
            ..
        } => true,
        FormSnapshot::SecondFactor(SecondFactorOptions {
            purpose: FlowPurpose::AccountRecovery,
            ..
        }) => true,
        FormSnapshot::PasskeyWaiting { prior, .. } => matches!(prior.purpose, FlowPurpose::AccountRecovery),
        // The 2FA recovery press only exists on a second-factor screen, whose
        // purpose the origin preserves. A login-purpose recovery falls through
        // to the password step, exactly like a login OTT.
        FormSnapshot::Recovery {
            kind: RecoveryKind::TwoFactor(_),
            ..
        } => from.purpose() == FlowPurpose::AccountRecovery,
        // reason: a password step cannot continue an account-recovery snapshot
        // (its key leg completes locally), a login-purpose factor, or a plain
        // email/password form.
        FormSnapshot::EmailCode {
            purpose: FlowPurpose::Login,
            ..
        }
        | FormSnapshot::SecondFactor(SecondFactorOptions {
            purpose: FlowPurpose::Login,
            ..
        }) => false,
        FormSnapshot::Email(_) | FormSnapshot::Password { .. } | FormSnapshot::Recovery { .. } => false,
        // reason: a reset form never continues account recovery; its key leg is done.
        FormSnapshot::ChangePassword { .. } => false,
    }
}

/// `Recovery(Account)` origin (`docs/design/auth.md` §3.1): `Password` when
/// the recovery started there, else the typed email.
/// Recovery is admitted only on the password screen, so the OTT and 2FA
/// stages also restore it on `Back` (official `/verify` mount redirects to
/// `/credentials`, `verify.tsx:207-208`); other origins are kept as stored.
fn recovery_origin(from: &FormSnapshot) -> crate::machine::RecoveryOrigin {
    use crate::machine::RecoveryOrigin as Origin;
    // reason: every new `FormSnapshot` variant needs an explicit decision here; a
    // wildcard would silently misroute its recovery origin.
    match from {
        FormSnapshot::Password { email } => Origin::Password { email: email.clone() },
        FormSnapshot::Email(field) => Origin::Email(field.clone()),
        FormSnapshot::EmailCode { email, purpose, .. } if *purpose == FlowPurpose::AccountRecovery => {
            Origin::Password { email: email.clone() }
        }
        FormSnapshot::EmailCode { email, .. } => Origin::Email(crate::machine::EmailField::unchecked(email.clone())),
        FormSnapshot::SecondFactor(opts) | FormSnapshot::PasskeyWaiting { prior: opts, .. } => match opts.purpose {
            FlowPurpose::AccountRecovery => Origin::Password {
                email: opts.email.clone(),
            },
            FlowPurpose::Login => Origin::Email(crate::machine::EmailField::unchecked(opts.email.clone())),
        },
        FormSnapshot::Recovery {
            email, kind, origin, ..
        } => match kind {
            RecoveryKind::Account => Origin::Password { email: email.clone() },
            RecoveryKind::TwoFactor(_) => origin.clone(),
        },
        FormSnapshot::ChangePassword { email, .. } => Origin::Password { email: email.clone() },
    }
}

/// Origin for `EngineTwoFactorRecoveryReady`: full fidelity to where the 2FA step started.
pub(super) fn two_factor_origin(from: &FormSnapshot) -> crate::machine::RecoveryOrigin {
    use crate::machine::RecoveryOrigin as Origin;
    match from {
        FormSnapshot::Email(field) => Origin::Email(field.clone()),
        FormSnapshot::EmailCode { email, .. } => Origin::Email(crate::machine::EmailField::unchecked(email.clone())),
        FormSnapshot::Password { email } => Origin::Password { email: email.clone() },
        FormSnapshot::SecondFactor(opts) => Origin::SecondFactor(opts.clone()),
        FormSnapshot::PasskeyWaiting { prior, phase } => Origin::PasskeyWaiting {
            prior: prior.clone(),
            phase: match phase {
                crate::machine::PasskeyPhase::Stalled => crate::machine::PasskeyIdlePhase::Stalled,
                crate::machine::PasskeyPhase::Waiting | crate::machine::PasskeyPhase::Checking { .. } => {
                    crate::machine::PasskeyIdlePhase::Waiting
                }
            },
        },
        FormSnapshot::Recovery { origin, .. } => origin.clone(),
        FormSnapshot::ChangePassword { email, .. } => Origin::Password { email: email.clone() },
    }
}

fn failed_transient(from: &FormSnapshot) -> (AuthState, Vec<AuthEffect>) {
    (
        AuthState::Failed {
            error: crate::error::AuthError::new(AuthErrorKind::Transient),
            return_to: Box::new(from.clone()),
        },
        vec![AuthEffect::ClearSecrets, AuthEffect::Redraw],
    )
}

pub(super) fn passkey_browser_url(prior: &SecondFactorOptions) -> Option<ente_sync::auth::PasskeyUrl> {
    prior.factors.passkey_target().cloned()
}
