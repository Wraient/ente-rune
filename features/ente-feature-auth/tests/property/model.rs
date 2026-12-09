#![forbid(unsafe_code)]

//! Shared model helpers for the auth property oracle: attempt bookkeeping,
//! timer tracking, and the command a transition may send.
//!
use ente_feature_auth::{
    Attempt, AuthEffect, AuthErrorKind, AuthEvent, AuthState, EngineAuthState, FormSnapshot, IdleResend, PasskeyPhase,
    RecoveryOrigin, ResendPhase, SecondFactorMethods, SecondFactorOptions, TwoFactorKind,
};

/// Test-owned policy from the S3 error table; never consult the reducer's helper.
pub fn retryable(kind: AuthErrorKind) -> bool {
    match kind {
        AuthErrorKind::IncorrectPassword
        | AuthErrorKind::IncorrectEmailCode
        | AuthErrorKind::EmailCodeExpired
        | AuthErrorKind::EmailRateLimited
        | AuthErrorKind::IncorrectTotp
        | AuthErrorKind::TotpRateLimited
        | AuthErrorKind::TwoFactorRecoveryNotConfigured
        | AuthErrorKind::IncorrectRecoveryKey
        | AuthErrorKind::NotRegistered
        | AuthErrorKind::SignupIncomplete
        | AuthErrorKind::KeyDerivationFailed
        | AuthErrorKind::PasswordGenerationFailed
        | AuthErrorKind::PasswordChangeFailed
        | AuthErrorKind::NetworkUnavailable
        | AuthErrorKind::Transient => true,
        AuthErrorKind::SessionExpired
        | AuthErrorKind::Unsupported
        | AuthErrorKind::SaveFailed
        | AuthErrorKind::EngineFatal
        | AuthErrorKind::AlreadyRunning => false,
    }
}

/// Test-owned boot-fatal policy from the S3 error table; never consult the reducer's
/// helper. A dead worker and a second instance own the profile, so neither can be retried
/// in-flow.
pub fn boot_fatal(kind: AuthErrorKind) -> bool {
    matches!(kind, AuthErrorKind::EngineFatal | AuthErrorKind::AlreadyRunning)
}

/// Restore the public snapshot fields according to the design table, independently
/// of the production restore function and IdleResend conversion helper.
pub fn restored_form(snapshot: &FormSnapshot) -> AuthState {
    match snapshot {
        FormSnapshot::Email(field) => AuthState::Email(field.clone()),
        FormSnapshot::EmailCode {
            email,
            purpose,
            resend,
            wrong,
        } => AuthState::EmailCode {
            email: email.clone(),
            purpose: *purpose,
            wrong: *wrong,
            resend: match resend {
                IdleResend::Ready => ResendPhase::Ready,
                IdleResend::Cooldown { timer } => ResendPhase::Cooldown { timer: *timer },
                IdleResend::Failed(kind) => ResendPhase::Failed(*kind),
            },
        },
        FormSnapshot::Password { email } => AuthState::Password { email: email.clone() },
        FormSnapshot::SecondFactor(opts) => AuthState::SecondFactor(opts.clone()),
        FormSnapshot::PasskeyWaiting { prior, phase } => AuthState::PasskeyWaiting {
            prior: prior.clone(),
            phase: match phase {
                PasskeyPhase::Stalled => PasskeyPhase::Stalled,
                PasskeyPhase::Waiting | PasskeyPhase::Checking { .. } => PasskeyPhase::Waiting,
            },
        },
        FormSnapshot::Recovery { email, kind, origin } => AuthState::Recovery {
            email: email.clone(),
            kind: *kind,
            origin: origin.clone(),
        },
        FormSnapshot::ChangePassword { email, session } => AuthState::ChangePassword {
            email: email.clone(),
            session: *session,
        },
    }
}

pub fn issued_in(fx: &[AuthEffect], out: &mut Vec<Attempt>) {
    for e in fx {
        let attempt = match e {
            AuthEffect::SendLoginStart { attempt, .. }
            | AuthEffect::SendPassword { attempt }
            | AuthEffect::SendNewPassword { attempt }
            | AuthEffect::SendCode { attempt }
            | AuthEffect::SendResend { attempt }
            | AuthEffect::SendPollPasskey { attempt, .. }
            | AuthEffect::SendPasskeyDeepLink { attempt }
            | AuthEffect::SendStartAccountRecovery { attempt }
            | AuthEffect::SendStartTwoFactorRecovery { attempt, .. }
            | AuthEffect::SendRecovery { attempt, .. } => Some(*attempt),
            _ => None,
        };
        if let Some(a) = attempt {
            if let Some(previous) = out.last() {
                assert!(a > *previous, "attempts must strictly increase: {out:?} then {a}");
            }
            assert_ne!(a, 0, "0 is never issued");
            out.push(a);
        }
    }
}

pub fn held_attempts(state: &AuthState) -> Vec<Attempt> {
    let mut out = Vec::new();
    match state {
        AuthState::Busy { attempt, return_to } => {
            out.push(*attempt);
            out.extend(held_snapshot_attempts(return_to));
        }
        AuthState::Failed { return_to, .. } => out.extend(held_snapshot_attempts(return_to)),
        AuthState::EmailCode {
            resend: ResendPhase::Sending { attempt } | ResendPhase::Cooldown { timer: attempt },
            ..
        } => {
            out.push(*attempt);
        }
        AuthState::PasskeyWaiting {
            phase: PasskeyPhase::Checking { attempt, .. },
            ..
        } => out.push(*attempt),
        _ => {}
    }
    out
}

pub fn held_snapshot_attempts(snapshot: &FormSnapshot) -> Vec<Attempt> {
    match snapshot {
        FormSnapshot::EmailCode {
            resend: IdleResend::Cooldown { timer },
            ..
        } => vec![*timer],
        _ => vec![],
    }
}

/// The resend timer the shell currently owns, if any.
pub fn armed(state: &AuthState) -> Option<Attempt> {
    match state {
        AuthState::EmailCode {
            resend: ResendPhase::Cooldown { timer },
            ..
        } => Some(*timer),
        AuthState::Busy { return_to, .. } | AuthState::Failed { return_to, .. } => match return_to.as_ref() {
            FormSnapshot::EmailCode {
                resend: IdleResend::Cooldown { timer },
                ..
            } => Some(*timer),
            _ => None,
        },
        _ => None,
    }
}
pub fn is_email_family(state: &AuthState) -> bool {
    match state {
        AuthState::EmailCode { .. } => true,
        AuthState::Busy { return_to, .. } | AuthState::Failed { return_to, .. } => {
            matches!(return_to.as_ref(), FormSnapshot::EmailCode { .. })
        }
        _ => false,
    }
}

/// The passkey URLs an options value carries, matched directly on the enum so the
/// oracle never calls the machine's own `passkey_url` helper.
pub fn collect_passkey_url(factors: &SecondFactorMethods, out: &mut Vec<ente_sync::auth::PasskeyUrl>) {
    match factors {
        SecondFactorMethods::TotpOnly => {}
        SecondFactorMethods::PasskeyOnly { url } => out.push(url.clone()),
        SecondFactorMethods::Both { passkey_url } => out.push(passkey_url.clone()),
    }
}

pub fn passkey_urls_in_snapshot(snapshot: &FormSnapshot, out: &mut Vec<ente_sync::auth::PasskeyUrl>) {
    let mut push = |o: &SecondFactorOptions| collect_passkey_url(&o.factors, out);
    match snapshot {
        FormSnapshot::SecondFactor(o) => push(o),
        FormSnapshot::PasskeyWaiting { prior, .. } => push(prior),
        FormSnapshot::Recovery {
            origin: RecoveryOrigin::SecondFactor(o) | RecoveryOrigin::PasskeyWaiting { prior: o, .. },
            ..
        } => push(o),
        FormSnapshot::Recovery { .. } => {}
        _ => {}
    }
}

pub fn passkey_urls_in_state(state: &AuthState) -> Vec<ente_sync::auth::PasskeyUrl> {
    let mut out = Vec::new();
    let mut push = |o: &SecondFactorOptions| collect_passkey_url(&o.factors, &mut out);
    match state {
        AuthState::SecondFactor(o) => push(o),
        AuthState::PasskeyWaiting { prior, .. } => push(prior),
        AuthState::Busy { return_to, .. } | AuthState::Failed { return_to, .. } => {
            passkey_urls_in_snapshot(return_to, &mut out);
        }
        AuthState::Recovery {
            origin: RecoveryOrigin::SecondFactor(o) | RecoveryOrigin::PasskeyWaiting { prior: o, .. },
            ..
        } => push(o),
        AuthState::RecoveryHelp { return_to, .. } => {
            if let FormSnapshot::Recovery {
                origin: RecoveryOrigin::SecondFactor(o) | RecoveryOrigin::PasskeyWaiting { prior: o, .. },
                ..
            } = return_to.as_ref()
            {
                push(o);
            }
        }
        _ => {}
    }
    out
}

pub fn passkey_urls_in_event(event: &AuthEvent) -> Vec<ente_sync::auth::PasskeyUrl> {
    let mut out = Vec::new();
    if let AuthEvent::EngineAuthChanged {
        state: EngineAuthState::SecondFactor(o),
        ..
    } = event
    {
        collect_passkey_url(&o.factors, &mut out);
    }
    out
}

/// Independent model of the single allowed silent update: a matching `ResendTick`
/// flips a stored email-code cooldown to `Ready` inside `Busy`/`Failed`.
pub fn ticked(pre: &AuthState, timer: Attempt) -> Option<AuthState> {
    let update = |return_to: &FormSnapshot, wrap: &dyn Fn(FormSnapshot) -> AuthState| {
        let FormSnapshot::EmailCode {
            email,
            purpose,
            resend: IdleResend::Cooldown { timer: armed },
            wrong,
        } = return_to
        else {
            return None;
        };
        if *armed != timer {
            return None;
        }
        Some(wrap(FormSnapshot::EmailCode {
            email: email.clone(),
            purpose: *purpose,
            resend: IdleResend::Ready,
            wrong: *wrong,
        }))
    };
    match pre {
        AuthState::Busy { attempt, return_to } => update(return_to, &|snapshot| AuthState::Busy {
            attempt: *attempt,
            return_to: Box::new(snapshot),
        }),
        AuthState::Failed { error, return_to } => {
            let error = error.clone();
            update(return_to, &|snapshot| AuthState::Failed {
                error: error.clone(),
                return_to: Box::new(snapshot),
            })
        }
        _ => None,
    }
}

/// The command attempt an engine answer claims to answer, if any. Timer ticks and
/// cooldown timers live in the separate tick check below: a retained timer id must
/// never make an outdated engine answer look current.
pub fn engine_answer_attempt(event: &AuthEvent) -> Option<Attempt> {
    match event {
        AuthEvent::EngineAuthChanged { attempt: Some(a), .. }
        | AuthEvent::EngineError { attempt: Some(a), .. }
        | AuthEvent::EngineTwoFactorRecoveryReady { attempt: a, .. } => Some(*a),
        AuthEvent::EngineResendSent { attempt: a } | AuthEvent::EnginePasskeyPending { attempt: a } => Some(*a),
        _ => None,
    }
}

/// Whether the second factor offers the requested recovery path, written out instead
/// of calling the implementation's `supports` helper so a shared mistake cannot hide.
pub fn model_supports(factors: &SecondFactorMethods, kind: &TwoFactorKind) -> bool {
    matches!(
        (factors, kind),
        (SecondFactorMethods::TotpOnly, TwoFactorKind::Totp)
            | (SecondFactorMethods::PasskeyOnly { .. }, TwoFactorKind::Passkey)
            | (SecondFactorMethods::Both { .. }, _)
    )
}

/// Whether the typed address submits, written out instead of calling the
/// implementation's `email_validity` so a shared mistake cannot hide: non-empty,
/// one `@`, no spaces, and a dotted domain of non-empty labels. (The oracle stays
/// coarser than the machine on purpose; the exact zod edge cases are pinned by unit
/// tests with literal addresses.)
pub fn model_email_valid(text: &str) -> bool {
    let text = text.trim();
    if text.is_empty() || text.contains(' ') {
        return false;
    }
    let Some((local, domain)) = text.split_once('@') else {
        return false;
    };
    if local.is_empty() || domain.contains('@') {
        return false;
    }
    let mut labels = domain.split('.');
    match (labels.next(), labels.next()) {
        (Some(_), Some(_)) => labels.all(|label| !label.is_empty()),
        _ => false,
    }
}

/// The one command a state and event may send, if any — the oracle's independent
/// re-derivation of the transition table's active rows.
pub fn expected_command(pre: &AuthState, event: &AuthEvent) -> Option<&'static str> {
    match (pre, event) {
        (AuthState::Email(field), AuthEvent::SubmitEmail) if model_email_valid(&field.text) => Some("SendLoginStart"),
        (
            AuthState::EmailCode {
                resend:
                    ente_feature_auth::ResendPhase::Ready
                    | ente_feature_auth::ResendPhase::Cooldown { .. }
                    | ente_feature_auth::ResendPhase::Failed(_),
                ..
            },
            AuthEvent::SubmitCode { is_six_digits: true },
        ) => Some("SendCode"),
        (AuthState::Password { .. }, AuthEvent::SubmitPassword { non_empty: true }) => Some("SendPassword"),
        (AuthState::ChangePassword { .. }, AuthEvent::SubmitNewPassword { non_empty: true }) => Some("SendNewPassword"),
        (AuthState::Password { .. }, AuthEvent::RecoverAccount) => Some("SendStartAccountRecovery"),
        // reason: a passkey-only choice has no TOTP field, so a code submit there is
        // a stale event, not user input. Written out instead of calling the
        // implementation's `accepts_code` helper so a shared mistake cannot hide.
        (AuthState::SecondFactor(opts), AuthEvent::SubmitCode { is_six_digits: true })
            if !matches!(opts.factors, SecondFactorMethods::PasskeyOnly { .. }) =>
        {
            Some("SendCode")
        }
        (AuthState::SecondFactor(opts), AuthEvent::RecoverTwoFactor(kind)) if model_supports(&opts.factors, kind) => {
            Some("SendStartTwoFactorRecovery")
        }
        (
            AuthState::PasskeyWaiting {
                phase: PasskeyPhase::Waiting | PasskeyPhase::Stalled,
                ..
            },
            AuthEvent::CheckPasskeyStatus,
        ) => Some("SendPollPasskey"),
        (
            AuthState::PasskeyWaiting {
                phase: PasskeyPhase::Waiting | PasskeyPhase::Stalled,
                ..
            },
            AuthEvent::PasskeyDeepLinkArrived,
        ) => Some("SendPasskeyDeepLink"),
        // A finish link on an error over the waiting form restores and re-checks.
        (AuthState::Failed { return_to, .. }, AuthEvent::PasskeyDeepLinkArrived)
            if matches!(return_to.as_ref(), FormSnapshot::PasskeyWaiting { .. }) =>
        {
            Some("SendPasskeyDeepLink")
        }
        (
            AuthState::PasskeyWaiting {
                phase:
                    PasskeyPhase::Checking {
                        attempt: expected,
                        deep_link_queued: true,
                    },
                ..
            },
            AuthEvent::EnginePasskeyPending { attempt } | AuthEvent::PasskeyPollExpired { attempt },
        ) if attempt == expected => Some("SendPasskeyDeepLink"),
        (
            AuthState::PasskeyWaiting {
                phase:
                    PasskeyPhase::Checking {
                        attempt: expected,
                        deep_link_queued: true,
                    },
                ..
            },
            AuthEvent::EngineError {
                attempt: Some(a),
                error,
            },
        ) if a == expected && retryable(error.kind()) && !boot_fatal(error.kind()) => Some("SendPasskeyDeepLink"),
        (AuthState::Recovery { .. }, AuthEvent::SubmitRecovery { non_empty: true }) => Some("SendRecovery"),
        (
            AuthState::PasskeyWaiting {
                phase: PasskeyPhase::Waiting | PasskeyPhase::Stalled,
                ..
            },
            AuthEvent::RecoverTwoFactor(TwoFactorKind::Passkey),
        ) => Some("SendStartTwoFactorRecovery"),
        (
            AuthState::SigningOutConfirm(_) | AuthState::SignOutNotAdmitted(_) | AuthState::SignOutFailed,
            AuthEvent::ConfirmSignOut,
        )
        | (AuthState::SignOutFailed | AuthState::SignOutNotAdmitted(_), AuthEvent::Retry) => Some("SendLogout"),
        _ => None,
    }
}

/// The live command attempt (a `Send*` the reducer is still waiting on), if any.
pub fn live_command_attempt(state: &AuthState) -> Option<Attempt> {
    match state {
        AuthState::Busy { attempt, .. } => Some(*attempt),
        AuthState::EmailCode {
            resend: ResendPhase::Sending { attempt },
            ..
        } => Some(*attempt),
        AuthState::PasskeyWaiting {
            phase: PasskeyPhase::Checking { attempt, .. },
            ..
        } => Some(*attempt),
        _ => None,
    }
}

/// The live passkey poll attempt, if one is in flight.
pub fn checking_attempt(state: &AuthState) -> Option<Attempt> {
    match state {
        AuthState::PasskeyWaiting {
            phase: PasskeyPhase::Checking { attempt, .. },
            ..
        } => Some(*attempt),
        _ => None,
    }
}

/// Every server-bound command in a transition's effects, in order. `SendLogout`
/// carries no attempt but still ends its flow: a transition sends at most one command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cmd {
    Send { name: &'static str, attempt: Attempt },
    Logout,
}

pub fn commands_of(fx: &[AuthEffect]) -> Vec<Cmd> {
    fx.iter()
        .filter_map(|e| match e {
            AuthEffect::SendLoginStart { attempt, .. } => Some(Cmd::Send {
                name: "SendLoginStart",
                attempt: *attempt,
            }),
            AuthEffect::SendPassword { attempt } => Some(Cmd::Send {
                name: "SendPassword",
                attempt: *attempt,
            }),
            AuthEffect::SendNewPassword { attempt } => Some(Cmd::Send {
                name: "SendNewPassword",
                attempt: *attempt,
            }),
            AuthEffect::SendCode { attempt } => Some(Cmd::Send {
                name: "SendCode",
                attempt: *attempt,
            }),
            AuthEffect::SendResend { attempt } => Some(Cmd::Send {
                name: "SendResend",
                attempt: *attempt,
            }),
            AuthEffect::SendPollPasskey { attempt, .. } => Some(Cmd::Send {
                name: "SendPollPasskey",
                attempt: *attempt,
            }),
            AuthEffect::SendPasskeyDeepLink { attempt } => Some(Cmd::Send {
                name: "SendPasskeyDeepLink",
                attempt: *attempt,
            }),
            AuthEffect::SendStartAccountRecovery { attempt } => Some(Cmd::Send {
                name: "SendStartAccountRecovery",
                attempt: *attempt,
            }),
            AuthEffect::SendStartTwoFactorRecovery { attempt, .. } => Some(Cmd::Send {
                name: "SendStartTwoFactorRecovery",
                attempt: *attempt,
            }),
            AuthEffect::SendRecovery { attempt, .. } => Some(Cmd::Send {
                name: "SendRecovery",
                attempt: *attempt,
            }),
            AuthEffect::SendLogout => Some(Cmd::Logout),
            _ => None,
        })
        .collect()
}

/// Test-owned lifetime contract for the single passkey poll and its deadline.
pub fn check_poll_lifetime(pre: &AuthState, event: &AuthEvent, post: &AuthState, fx: &[AuthEffect]) {
    for effect in fx {
        if let AuthEffect::SendPollPasskey { deadline_secs, .. } = effect {
            assert_eq!(
                *deadline_secs,
                ente_feature_auth::PASSKEY_POLL_DEADLINE_SECS,
                "polls require an absolute deadline"
            );
        }
    }
    let retired: Vec<_> = fx
        .iter()
        .filter_map(|e| match e {
            AuthEffect::RetirePasskeyPoll { attempt } => Some(*attempt),
            _ => None,
        })
        .collect();
    if let Some(attempt) = checking_attempt(pre)
        && checking_attempt(post) != Some(attempt)
    {
        assert_eq!(retired, [attempt], "every poll exit retires exactly its attempt");
        assert_eq!(
            fx.first(),
            Some(&AuthEffect::RetirePasskeyPoll { attempt }),
            "retire before follow-up effects"
        );
    } else {
        assert!(retired.is_empty(), "retire only an active poll that is ending");
    }
    if let AuthEvent::PasskeyPollExpired { attempt } = event {
        if let AuthState::PasskeyWaiting {
            prior,
            phase:
                PasskeyPhase::Checking {
                    attempt: active,
                    deep_link_queued,
                },
        } = pre
            && attempt == active
        {
            if *deep_link_queued {
                let AuthState::Busy {
                    attempt: follow,
                    return_to,
                } = post
                else {
                    panic!("queued expiry must consume handoff")
                };
                assert_ne!(follow, attempt);
                assert_eq!(
                    &**return_to,
                    &FormSnapshot::PasskeyWaiting {
                        prior: prior.clone(),
                        phase: PasskeyPhase::Waiting
                    }
                );
                assert_eq!(
                    fx,
                    [
                        AuthEffect::RetirePasskeyPoll { attempt: *attempt },
                        AuthEffect::SendPasskeyDeepLink { attempt: *follow },
                        AuthEffect::ClearSecrets,
                        AuthEffect::Redraw
                    ]
                );
            } else {
                assert_eq!(
                    post,
                    &AuthState::PasskeyWaiting {
                        prior: prior.clone(),
                        phase: PasskeyPhase::Stalled
                    }
                );
                assert_eq!(
                    fx,
                    [AuthEffect::RetirePasskeyPoll { attempt: *attempt }, AuthEffect::Redraw]
                );
            }
        } else {
            assert_eq!(post, pre, "expired old poll cannot change a later flow");
            assert!(fx.is_empty());
        }
    }
}
