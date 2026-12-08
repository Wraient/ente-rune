//! `SecondFactor`, `PasskeyWaiting`, `Recovery`, `RecoveryHelp` transitions
//! (`docs/design/auth.md` §3.1).
//!
//! Official behaviour: second-factor choice (`second-factor-choice.ts:30-68`,
//! `SecondFactorChoiceDialog.tsx:14-53`), TOTP (`two-factor/verify.tsx:24-82`,
//! `TwoFactorForm.tsx:19-109`), passkey waiting/checking/stalled
//! (`LoginComponents.tsx:74-158`, `PasskeyVerificationForm.tsx:19-132`), account and
//! 2FA recovery (`recover.tsx:25-85`, `two-factor/recover.tsx:32-141`,
//! `RecoveryForm.tsx:23-172`).

use crate::machine::{
    AuthEffect, AuthEvent, AuthState, EmailField, EngineAuthState, Field, FormSnapshot, PasskeyPhase, RecoveryKind,
    RecoveryOrigin, SecondFactorOptions, TwoFactorKind, next_attempt,
};
use crate::step::{arrival, passkey_browser_url, resumed_signed_in};

#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub(super) fn second_factor(opts: &SecondFactorOptions, event: &AuthEvent) -> (AuthState, Vec<AuthEffect>) {
    let here = || AuthState::SecondFactor(opts.clone());
    match event {
        AuthEvent::EngineError { error, .. } if error.kind().is_boot_fatal() => crate::step::engine_dead(error),
        AuthEvent::SubmitCode { is_six_digits: true } if opts.factors.accepts_code() => {
            let attempt = next_attempt();
            (
                AuthState::Busy {
                    attempt,
                    return_to: Box::new(FormSnapshot::SecondFactor(opts.clone())),
                },
                // reason: unlike the email code, the TOTP code stays in the view's
                // zeroizing buffer so a wrong sixth digit can be corrected without
                // re-entry (#65); the engine receives a zeroizing copy in `SendCode`.
                // Official `TwoFactorForm.tsx:36,39` resets the form on submit and on
                // error, which is the correction bug #65 tracks, not copied here.
                vec![AuthEffect::SendCode { attempt }, AuthEffect::Redraw],
            )
        }
        AuthEvent::OpenPasskey => match passkey_browser_url(opts) {
            // reason: `PasskeyOnly` auto-enters here, `Both` enters on user choice; with
            // no passkey URL (`TotpOnly`) the event is stale/misrouted and ignored.
            Some(url) => (
                AuthState::PasskeyWaiting {
                    prior: opts.clone(),
                    phase: PasskeyPhase::Waiting,
                },
                vec![
                    AuthEffect::OpenBrowser { url },
                    AuthEffect::ClearSecrets,
                    AuthEffect::Redraw,
                ],
            ),
            None => (here(), vec![]),
        },
        AuthEvent::RecoverTwoFactor(kind) if opts.factors.supports(*kind) => {
            let attempt = next_attempt();
            (
                AuthState::Busy {
                    attempt,
                    return_to: Box::new(FormSnapshot::SecondFactor(opts.clone())),
                },
                vec![
                    AuthEffect::SendStartTwoFactorRecovery { attempt, kind: *kind },
                    AuthEffect::ClearSecrets,
                    AuthEffect::Redraw,
                ],
            )
        }
        AuthEvent::Back => (
            AuthState::Email(EmailField::unchecked(opts.email.clone())),
            vec![
                AuthEffect::ClearSecrets,
                AuthEffect::Redraw,
                AuthEffect::Focus(Field::Email),
            ],
        ),
        AuthEvent::Restart => (
            AuthState::Email(EmailField::empty()),
            vec![
                AuthEffect::ClearSecrets,
                AuthEffect::Redraw,
                AuthEffect::Focus(Field::Email),
            ],
        ),
        AuthEvent::EngineAuthChanged {
            attempt: None,
            state: EngineAuthState::SignedIn { user_id, resumed: true },
        } => resumed_signed_in(*user_id, false),
        AuthEvent::SubmitCode { is_six_digits: false } if opts.factors.accepts_code() => {
            // reason: an incomplete `Enter` arms the inline `Required` on the TOTP form
            // and leaves the form in place (`TwoFactorForm.tsx:28-32`).
            (here(), vec![AuthEffect::Redraw])
        }
        AuthEvent::SubmitCode { .. } | AuthEvent::RecoverTwoFactor(_) => {
            // reason: a code submit on `PasskeyOnly`, or recovering through a disabled
            // factor, is a stale/misrouted event.
            (here(), vec![])
        }
        AuthEvent::EngineAuthChanged { .. }
        | AuthEvent::EngineResendSent { .. }
        | AuthEvent::EnginePasskeyPending { .. }
        | AuthEvent::EngineTwoFactorRecoveryReady { .. }
        | AuthEvent::EngineError { .. }
        | AuthEvent::SessionStorage(_)
        | AuthEvent::EditEmail(_)
        | AuthEvent::SubmitEmail
        | AuthEvent::SubmitPassword { .. }
        | AuthEvent::ResendCode
        | AuthEvent::ResendTick { .. }
        | AuthEvent::CheckPasskeyStatus
        | AuthEvent::PasskeyPollExpired { .. }
        | AuthEvent::PasskeyDeepLinkArrived
        | AuthEvent::RecoverAccount
        | AuthEvent::SubmitRecovery { .. }
        | AuthEvent::ShowNoRecoveryKeyHelp
        | AuthEvent::DismissHelp
        | AuthEvent::Retry
        | AuthEvent::RequestSignOut
        | AuthEvent::ConfirmSignOut
        | AuthEvent::CancelSignOut
        | AuthEvent::LogoutNotAdmitted => (here(), vec![]),
    }
}

#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub(super) fn passkey_waiting(
    prior: &SecondFactorOptions,
    phase: PasskeyPhase,
    event: AuthEvent,
) -> (AuthState, Vec<AuthEffect>) {
    let here = || AuthState::PasskeyWaiting {
        prior: prior.clone(),
        phase,
    };
    let snapshot = || {
        Box::new(FormSnapshot::PasskeyWaiting {
            prior: prior.clone(),
            phase: match phase {
                PasskeyPhase::Stalled => PasskeyPhase::Stalled,
                PasskeyPhase::Waiting | PasskeyPhase::Checking { .. } => PasskeyPhase::Waiting,
            },
        })
    };
    match event {
        AuthEvent::EngineError { error, .. } if error.kind().is_boot_fatal() => crate::step::engine_dead(&error),
        AuthEvent::OpenPasskey if matches!(phase, PasskeyPhase::Waiting | PasskeyPhase::Stalled) => {
            // reason: re-opening resets `Stalled` (the browser window may have been
            // closed); the guard proves no poll is in flight, and `None` (unreachable:
            // `prior` always carries a passkey URL here) fails closed.
            match passkey_browser_url(prior) {
                Some(url) => (
                    AuthState::PasskeyWaiting {
                        prior: prior.clone(),
                        phase: PasskeyPhase::Waiting,
                    },
                    vec![AuthEffect::OpenBrowser { url }, AuthEffect::Redraw],
                ),
                None => (here(), vec![]),
            }
        }
        AuthEvent::CheckPasskeyStatus if matches!(phase, PasskeyPhase::Waiting | PasskeyPhase::Stalled) => {
            let attempt = next_attempt();
            (
                AuthState::PasskeyWaiting {
                    prior: prior.clone(),
                    phase: PasskeyPhase::Checking {
                        attempt,
                        deep_link_queued: false,
                    },
                },
                vec![
                    AuthEffect::SendPollPasskey {
                        attempt,
                        deadline_secs: crate::PASSKEY_POLL_DEADLINE_SECS,
                    },
                    AuthEffect::Redraw,
                ],
            )
        }
        AuthEvent::PasskeyDeepLinkArrived if matches!(phase, PasskeyPhase::Waiting | PasskeyPhase::Stalled) => {
            let attempt = next_attempt();
            (
                AuthState::Busy {
                    attempt,
                    return_to: snapshot(),
                },
                vec![
                    AuthEffect::SendPasskeyDeepLink { attempt },
                    AuthEffect::ClearSecrets,
                    AuthEffect::Redraw,
                ],
            )
        }
        AuthEvent::PasskeyDeepLinkArrived => {
            // reason: only `Checking` reaches here (guards above took `Waiting`/`Stalled`);
            // the poll stays single-flight and the deep link defers to its answer.
            if let PasskeyPhase::Checking { attempt, .. } = phase {
                (
                    AuthState::PasskeyWaiting {
                        prior: prior.clone(),
                        phase: PasskeyPhase::Checking {
                            attempt,
                            deep_link_queued: true,
                        },
                    },
                    vec![AuthEffect::Redraw],
                )
            } else {
                (here(), vec![])
            }
        }
        AuthEvent::EnginePasskeyPending { attempt } | AuthEvent::PasskeyPollExpired { attempt }
            if matches!(
                phase,
                PasskeyPhase::Checking { attempt: e, .. } if e == attempt
            ) =>
        {
            if matches!(
                phase,
                PasskeyPhase::Checking {
                    deep_link_queued: true,
                    ..
                }
            ) {
                // reason: the queued deep link arrived while the poll was in flight; the
                // poll answered pending or expired, so consume the queued handoff now.
                let follow = next_attempt();
                (
                    AuthState::Busy {
                        attempt: follow,
                        return_to: snapshot(),
                    },
                    vec![
                        AuthEffect::SendPasskeyDeepLink { attempt: follow },
                        AuthEffect::ClearSecrets,
                        AuthEffect::Redraw,
                    ],
                )
            } else {
                (
                    AuthState::PasskeyWaiting {
                        prior: prior.clone(),
                        phase: PasskeyPhase::Stalled,
                    },
                    vec![AuthEffect::Redraw],
                )
            }
        }
        AuthEvent::EngineAuthChanged {
            attempt: Some(a),
            state: engine,
        } if matches!(
            phase,
            PasskeyPhase::Checking { attempt: e, .. } if e == a
        ) =>
        {
            let (next, mut fx) = arrival(&snapshot(), &engine);
            // reason: any exit from `Checking` drops the queued deep-link secret; the
            // arrival already clears on `SignedIn`, this covers every other destination.
            fx.insert(0, AuthEffect::ClearSecrets);
            (next, fx)
        }
        AuthEvent::EngineError {
            attempt: Some(a),
            error,
        } if matches!(
            phase,
            PasskeyPhase::Checking { attempt: e, .. } if e == a
        ) =>
        {
            if !error.retryable() {
                (
                    AuthState::Failed {
                        error,
                        return_to: Box::new(FormSnapshot::Email(EmailField::empty())),
                    },
                    vec![AuthEffect::ClearSecrets, AuthEffect::Redraw],
                )
            } else if matches!(
                phase,
                PasskeyPhase::Checking {
                    deep_link_queued: true,
                    ..
                }
            ) {
                let follow = next_attempt();
                (
                    AuthState::Busy {
                        attempt: follow,
                        return_to: snapshot(),
                    },
                    vec![
                        AuthEffect::SendPasskeyDeepLink { attempt: follow },
                        AuthEffect::ClearSecrets,
                        AuthEffect::Redraw,
                    ],
                )
            } else {
                (
                    AuthState::Failed {
                        error,
                        return_to: snapshot(),
                    },
                    vec![AuthEffect::ClearSecrets, AuthEffect::Redraw],
                )
            }
        }
        AuthEvent::RecoverTwoFactor(TwoFactorKind::Passkey)
            if matches!(phase, PasskeyPhase::Waiting | PasskeyPhase::Stalled) =>
        {
            let attempt = next_attempt();
            (
                AuthState::Busy {
                    attempt,
                    return_to: snapshot(),
                },
                vec![
                    AuthEffect::SendStartTwoFactorRecovery {
                        attempt,
                        kind: TwoFactorKind::Passkey,
                    },
                    AuthEffect::ClearSecrets,
                    AuthEffect::Redraw,
                ],
            )
        }
        AuthEvent::Back if matches!(phase, PasskeyPhase::Waiting | PasskeyPhase::Stalled) => {
            // reason: `Back` during `Checking` is disabled so a poll can never commit a
            // session behind the login screen; the guard proves no poll is in flight.
            (
                AuthState::SecondFactor(prior.clone()),
                vec![AuthEffect::ClearSecrets, AuthEffect::Redraw],
            )
        }
        AuthEvent::Restart if matches!(phase, PasskeyPhase::Waiting | PasskeyPhase::Stalled) => (
            AuthState::Email(EmailField::empty()),
            vec![
                AuthEffect::ClearSecrets,
                AuthEffect::Redraw,
                AuthEffect::Focus(Field::Email),
            ],
        ),
        // Official navigation stays disabled during a check:
        // web/apps/photos/src/components/auth/PasskeyVerificationForm.tsx:52-57,120-125.
        AuthEvent::OpenPasskey
        | AuthEvent::CheckPasskeyStatus
        | AuthEvent::RecoverTwoFactor(_)
        | AuthEvent::Back
        | AuthEvent::Restart => {
            // reason: while `Checking` a second poll, a browser re-open, a recovery, or
            // navigation would orphan the in-flight poll; all stay disabled.
            (here(), vec![])
        }
        AuthEvent::EngineAuthChanged {
            attempt: None,
            state: EngineAuthState::SignedIn { user_id, resumed: true },
        } => resumed_signed_in(user_id, false),
        AuthEvent::EngineAuthChanged { .. }
        | AuthEvent::EngineResendSent { .. }
        | AuthEvent::EnginePasskeyPending { .. }
        | AuthEvent::PasskeyPollExpired { .. }
        | AuthEvent::EngineTwoFactorRecoveryReady { .. }
        | AuthEvent::EngineError { .. }
        | AuthEvent::ResendTick { .. } => (here(), vec![]),
        AuthEvent::SessionStorage(_)
        | AuthEvent::EditEmail(_)
        | AuthEvent::SubmitEmail
        | AuthEvent::SubmitCode { .. }
        | AuthEvent::SubmitPassword { .. }
        | AuthEvent::ResendCode
        | AuthEvent::RecoverAccount
        | AuthEvent::SubmitRecovery { .. }
        | AuthEvent::ShowNoRecoveryKeyHelp
        | AuthEvent::DismissHelp
        | AuthEvent::Retry
        | AuthEvent::RequestSignOut
        | AuthEvent::ConfirmSignOut
        | AuthEvent::CancelSignOut
        | AuthEvent::LogoutNotAdmitted => (here(), vec![]),
    }
}

#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub(super) fn recovery(
    email: &str,
    kind: RecoveryKind,
    origin: &RecoveryOrigin,
    event: &AuthEvent,
) -> (AuthState, Vec<AuthEffect>) {
    let here = || AuthState::Recovery {
        email: email.into(),
        kind,
        origin: origin.clone(),
    };
    match event {
        AuthEvent::EngineError { error, .. } if error.kind().is_boot_fatal() => crate::step::engine_dead(error),
        AuthEvent::SubmitRecovery { non_empty: true } => {
            let attempt = next_attempt();
            (
                AuthState::Busy {
                    attempt,
                    return_to: Box::new(FormSnapshot::Recovery {
                        email: email.into(),
                        kind,
                        origin: origin.clone(),
                    }),
                },
                // reason: unlike the password submit, the recovery key stays in
                // its buffer for correction — official formik retains the value
                // on a field error (`RecoveryForm.tsx:80-93`), and a 24-word
                // key must not need retyping after a correctable
                // `Incorrect recovery key`. The engine gets a zeroizing copy
                // in `SendRecovery`; leaving the form clears it (Back, Restart,
                // `SignedIn`, help → Restart, engine-fatal, and the arrival
                // rule for `SignedOut` → `SaveFailed`).
                vec![AuthEffect::SendRecovery { attempt, kind }, AuthEffect::Redraw],
            )
        }
        AuthEvent::SubmitRecovery { non_empty: false } => (here(), vec![AuthEffect::Redraw]),
        AuthEvent::ShowNoRecoveryKeyHelp => (
            AuthState::RecoveryHelp {
                kind,
                return_to: Box::new(FormSnapshot::Recovery {
                    email: email.into(),
                    kind,
                    origin: origin.clone(),
                }),
            },
            vec![AuthEffect::Redraw],
        ),
        AuthEvent::Back => {
            // reason: `Back` restores the form the recovery started from, so keyboard
            // focus returns to that form's primary field; the button-only
            // `PasskeyWaiting` screen takes no focus target.
            let (next, focus) = match origin {
                RecoveryOrigin::Email(field) => (AuthState::Email(field.clone()), Some(Field::Email)),
                RecoveryOrigin::Password { email } => {
                    (AuthState::Password { email: email.clone() }, Some(Field::Password))
                }
                RecoveryOrigin::SecondFactor(opts) => (
                    AuthState::SecondFactor(opts.clone()),
                    opts.factors.accepts_code().then_some(Field::Code),
                ),
                RecoveryOrigin::PasskeyWaiting { prior: opts, phase } => (
                    AuthState::PasskeyWaiting {
                        prior: opts.clone(),
                        phase: match phase {
                            crate::machine::PasskeyIdlePhase::Waiting => PasskeyPhase::Waiting,
                            crate::machine::PasskeyIdlePhase::Stalled => PasskeyPhase::Stalled,
                        },
                    },
                    None,
                ),
            };
            let mut fx = vec![AuthEffect::ClearSecrets, AuthEffect::Redraw];
            if let Some(field) = focus {
                fx.push(AuthEffect::Focus(field));
            }
            (next, fx)
        }
        AuthEvent::Restart => (
            AuthState::Email(EmailField::empty()),
            vec![
                AuthEffect::ClearSecrets,
                AuthEffect::Redraw,
                AuthEffect::Focus(Field::Email),
            ],
        ),
        AuthEvent::EngineAuthChanged {
            attempt: None,
            state: EngineAuthState::SignedIn { user_id, resumed: true },
        } => resumed_signed_in(*user_id, false),
        AuthEvent::EngineAuthChanged { .. }
        | AuthEvent::EngineResendSent { .. }
        | AuthEvent::EnginePasskeyPending { .. }
        | AuthEvent::EngineTwoFactorRecoveryReady { .. }
        | AuthEvent::EngineError { .. }
        | AuthEvent::SessionStorage(_)
        | AuthEvent::EditEmail(_)
        | AuthEvent::SubmitEmail
        | AuthEvent::SubmitCode { .. }
        | AuthEvent::SubmitPassword { .. }
        | AuthEvent::ResendCode
        | AuthEvent::ResendTick { .. }
        | AuthEvent::OpenPasskey
        | AuthEvent::CheckPasskeyStatus
        | AuthEvent::PasskeyPollExpired { .. }
        | AuthEvent::PasskeyDeepLinkArrived
        | AuthEvent::RecoverAccount
        | AuthEvent::RecoverTwoFactor(_)
        | AuthEvent::DismissHelp
        | AuthEvent::Retry
        | AuthEvent::RequestSignOut
        | AuthEvent::ConfirmSignOut
        | AuthEvent::CancelSignOut
        | AuthEvent::LogoutNotAdmitted => (here(), vec![]),
    }
}

#[deny(clippy::wildcard_enum_match_arm, clippy::match_wildcard_for_single_variants)]
pub(super) fn recovery_help(
    kind: RecoveryKind,
    return_to: &FormSnapshot,
    event: &AuthEvent,
) -> (AuthState, Vec<AuthEffect>) {
    match event {
        AuthEvent::EngineError { error, .. } if error.kind().is_boot_fatal() => crate::step::engine_dead(error),
        AuthEvent::DismissHelp | AuthEvent::Back => {
            let (next, focus) = crate::step::restore(return_to);
            let mut fx = vec![AuthEffect::Redraw];
            if let Some(field) = focus {
                fx.push(AuthEffect::Focus(field));
            }
            (next, fx)
        }
        AuthEvent::Restart => (
            AuthState::Email(EmailField::empty()),
            vec![
                AuthEffect::ClearSecrets,
                AuthEffect::Redraw,
                AuthEffect::Focus(Field::Email),
            ],
        ),
        AuthEvent::EngineAuthChanged {
            attempt: None,
            state: EngineAuthState::SignedIn { user_id, resumed: true },
        } => resumed_signed_in(*user_id, false),
        AuthEvent::EngineAuthChanged { .. }
        | AuthEvent::EngineResendSent { .. }
        | AuthEvent::EnginePasskeyPending { .. }
        | AuthEvent::EngineTwoFactorRecoveryReady { .. }
        | AuthEvent::EngineError { .. }
        | AuthEvent::SessionStorage(_)
        | AuthEvent::EditEmail(_)
        | AuthEvent::SubmitEmail
        | AuthEvent::SubmitCode { .. }
        | AuthEvent::SubmitPassword { .. }
        | AuthEvent::ResendCode
        | AuthEvent::ResendTick { .. }
        | AuthEvent::OpenPasskey
        | AuthEvent::CheckPasskeyStatus
        | AuthEvent::PasskeyPollExpired { .. }
        | AuthEvent::PasskeyDeepLinkArrived
        | AuthEvent::RecoverAccount
        | AuthEvent::RecoverTwoFactor(_)
        | AuthEvent::SubmitRecovery { .. }
        | AuthEvent::ShowNoRecoveryKeyHelp
        | AuthEvent::Retry
        | AuthEvent::RequestSignOut
        | AuthEvent::ConfirmSignOut
        | AuthEvent::CancelSignOut
        | AuthEvent::LogoutNotAdmitted => (
            AuthState::RecoveryHelp {
                kind,
                return_to: Box::new(return_to.clone()),
            },
            vec![],
        ),
    }
}
