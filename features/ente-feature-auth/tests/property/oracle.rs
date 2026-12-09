#![forbid(unsafe_code)]

//! Independent invariant oracle for the auth property walks.
//!
use self::model::*;
pub use self::model::{armed, issued_in};
use super::model;

use ente_feature_auth::{
    Attempt, AuthEffect, AuthEvent, AuthState, EngineAuthState, FormSnapshot, PasskeyPhase, ResendPhase,
};

pub fn check_invariants(pre: &AuthState, event: &AuthEvent, post: &AuthState, fx: &[AuthEffect], issued: &[Attempt]) {
    let deep_link_handled = matches!(pre, AuthState::PasskeyWaiting { .. })
        || matches!(
            pre,
            AuthState::Failed {
                return_to,
                ..
            } if matches!(return_to.as_ref(), FormSnapshot::PasskeyWaiting { .. })
        );
    if matches!(event, AuthEvent::PasskeyDeepLinkArrived) && !deep_link_handled {
        assert_eq!(post, pre, "ignored deep link changes no form state");
        assert_eq!(
            fx,
            [AuthEffect::DropDeepLink],
            "ignored deep link preserves typed credentials"
        );
    }
    if let (
        AuthState::Busy { .. },
        AuthEvent::EngineAuthChanged {
            attempt: None,
            state: EngineAuthState::SignedIn { user_id, resumed: true },
        },
    ) = (pre, event)
    {
        assert_eq!(
            post,
            &AuthState::SignedIn(ente_feature_auth::SignedInSession {
                user_id: *user_id,
                resumed: true,
                storage: None
            }),
            "untagged resume must complete outstanding auth work"
        );
        assert!(fx.contains(&AuthEffect::ClearSecrets));
        assert!(fx.contains(&AuthEffect::Redraw));
    }
    for (at, effect) in fx.iter().enumerate() {
        if matches!(
            effect,
            AuthEffect::SendPassword { .. }
                | AuthEffect::SendNewPassword { .. }
                | AuthEffect::SendCode { .. }
                | AuthEffect::SendRecovery { .. }
                | AuthEffect::SendPasskeyDeepLink { .. }
        ) {
            // The TOTP screen retains its code for correction (#65), and the
            // recovery form retains its key (`RecoveryForm.tsx:80-93`), so
            // their submits are the two secret sends deliberately not followed
            // by `ClearSecrets`. A present `ClearSecrets` must still come after
            // the send.
            let retains_secret_for_correction = (matches!(effect, AuthEffect::SendCode { .. })
                && matches!(
                    pre,
                    AuthState::SecondFactor(opts)
                        if !matches!(opts.factors, ente_feature_auth::SecondFactorMethods::PasskeyOnly { .. })
                ))
                || (matches!(effect, AuthEffect::SendRecovery { .. }) && matches!(pre, AuthState::Recovery { .. }))
                // reason: the reset form keeps both typed values for correction until the
                // command answers; `ClearSecrets` runs on the success/exit transition.
                || (matches!(effect, AuthEffect::SendNewPassword { .. })
                    && matches!(pre, AuthState::ChangePassword { .. }));
            if let Some(clear) = fx.iter().position(|e| matches!(e, AuthEffect::ClearSecrets)) {
                assert!(at < clear, "secret command must precede ClearSecrets: {fx:?}");
            } else {
                assert!(
                    retains_secret_for_correction,
                    "secret command must be followed by ClearSecrets: {fx:?}"
                );
            }
        }
    }
    if matches!(pre, AuthState::SigningOutInProgress(_)) && !matches!(post, AuthState::SigningOutInProgress(_)) {
        assert!(
            matches!(
                event,
                AuthEvent::EngineAuthChanged {
                    attempt: None,
                    state: EngineAuthState::SignedOut | EngineAuthState::SignOutFailed
                } | AuthEvent::LogoutNotAdmitted
            ) || matches!(event, AuthEvent::EngineError { error, .. } if boot_fatal(error.kind())),
            "logout progress requires engine completion"
        );
    }
    if let (
        AuthState::SigningOutInProgress(_),
        AuthEvent::EngineAuthChanged {
            attempt: None,
            state: result,
        },
    ) = (pre, event)
    {
        match result {
            EngineAuthState::SignedOut => {
                assert_eq!(
                    post,
                    &AuthState::Email(ente_feature_auth::EmailField::empty()),
                    "logout completion must resolve progress"
                );
                assert_eq!(
                    fx,
                    [
                        AuthEffect::ClearSecrets,
                        AuthEffect::Redraw,
                        AuthEffect::Focus(ente_feature_auth::Field::Email)
                    ]
                );
            }
            EngineAuthState::SignOutFailed => {
                assert_eq!(post, &AuthState::SignOutFailed, "logout failure must enable retry");
                assert_eq!(fx, [AuthEffect::Redraw]);
            }
            _ => {}
        }
    }
    if let (
        AuthState::SigningOutInProgress(ente_feature_auth::SignOutStart::First(session)),
        AuthEvent::LogoutNotAdmitted,
    ) = (pre, event)
    {
        assert_eq!(
            post,
            &AuthState::SignOutNotAdmitted(*session),
            "a refused first logout must offer the exact still-valid session back"
        );
    }
    if matches!(
        (pre, event),
        (
            AuthState::SigningOutInProgress(ente_feature_auth::SignOutStart::Retry),
            AuthEvent::LogoutNotAdmitted
        )
    ) {
        assert_eq!(
            post,
            &AuthState::SignOutFailed,
            "a refused retry must not offer a return to SignedIn"
        );
    }
    if matches!(pre, AuthState::SignOutNotAdmitted(_)) && matches!(post, AuthState::SignedIn(_)) {
        assert!(
            matches!(event, AuthEvent::CancelSignOut | AuthEvent::Back),
            "only Keep signed in may restore a not-admitted session: {event:?}"
        );
    }
    if matches!(pre, AuthState::BootFailed { .. }) {
        match event {
            AuthEvent::Restart => {
                assert_eq!(post, &AuthState::Booting);
                assert_eq!(fx, [AuthEffect::RestartEngine, AuthEffect::Redraw]);
            }
            AuthEvent::PasskeyDeepLinkArrived => {
                assert_eq!(post, pre);
                assert_eq!(fx, [AuthEffect::DropDeepLink]);
            }
            _ => {
                assert_eq!(post, pre, "BootFailed is terminal until Restart");
                assert!(fx.is_empty());
            }
        }
    }
    if matches!(
        pre,
        AuthState::EmailCode {
            resend: ResendPhase::Cooldown { .. },
            ..
        }
    ) && matches!(event, AuthEvent::Restart)
    {
        assert_eq!(
            post,
            &AuthState::Email(ente_feature_auth::EmailField::empty()),
            "Restart must abandon the armed cooldown"
        );
        assert_eq!(
            fx,
            [
                AuthEffect::ClearSecrets,
                AuthEffect::DisarmResendCooldown,
                AuthEffect::Redraw,
                AuthEffect::Focus(ente_feature_auth::Field::Email)
            ]
        );
    }
    // (b) every `Send*` attempt is nonzero and the walk's minted attempts strictly increase.
    if issued.len() >= 2 {
        let n = issued.len();
        assert!(
            issued[n - 1] > issued[n - 2],
            "attempts must strictly increase: {issued:?}"
        );
    }
    for a in issued {
        assert_ne!(*a, 0, "0 is never issued");
    }
    // (b) every attempt a state holds was minted by a `Send*` in this walk (never reused,
    // never fabricated).
    for a in held_attempts(post) {
        assert!(
            issued.contains(&a),
            "state holds unissued attempt {a} after {event:?}: {post:?}"
        );
    }
    // A dead engine worker ends every flow the same way, whatever the attempt: the
    // boot-fatal answer (`EngineFatal`/`AlreadyRunning`) moves any state to the terminal
    // `BootFailed` (whose only
    // action restarts the engine), because no awaited answer can ever arrive and
    // `Retry` would submit to a closed channel (`docs/design/auth.md` §3.1).
    if let AuthEvent::EngineError { error, .. } = event
        && boot_fatal(error.kind())
        && !matches!(pre, AuthState::BootFailed { .. })
    {
        assert_eq!(
            post,
            &AuthState::BootFailed { error: error.clone() },
            "fatal engine error must go terminal for {event:?}: {pre:?}"
        );
        let mut expected = vec![
            AuthEffect::DisarmResendCooldown,
            AuthEffect::ClearSecrets,
            AuthEffect::Redraw,
        ];
        if let Some(attempt) = checking_attempt(pre) {
            expected.insert(0, AuthEffect::RetirePasskeyPoll { attempt });
        }
        assert_eq!(fx, expected, "fatal engine error retires work and clears state");
    }
    // A transition that starts waiting for an answer must send the matching command
    // in the same step, and at most one command overall: a stored attempt that matches
    // no send would make the real answer look stale while the shell waits on a command
    // nobody sent, and a second send would run two commands against one state.
    // `ResendCode` has its own dedicated check below.
    let commands = commands_of(fx);
    // Recovery commands carry the factor being recovered: the event's factor on the
    // way in, the stored kind on the way out, and both must match the pre-state they
    // came from. A mismatched factor would run recovery against the wrong secret.
    if let (AuthState::Recovery { kind: pre_kind, .. }, AuthEvent::SubmitRecovery { non_empty: true }) = (pre, event) {
        let sent: Vec<_> = fx
            .iter()
            .filter_map(|e| match e {
                AuthEffect::SendRecovery { kind, .. } => Some(kind),
                _ => None,
            })
            .collect();
        assert_eq!(
            sent.as_slice(),
            [pre_kind],
            "submit sends the pre-state recovery kind for {event:?}: {pre:?} -> {post:?}"
        );
    }
    for e in fx {
        match e {
            AuthEffect::SendStartTwoFactorRecovery { kind, .. } => {
                if let AuthEvent::RecoverTwoFactor(expected) = event {
                    assert_eq!(
                        kind, expected,
                        "recovery command carries the entered factor for {event:?}: {pre:?}"
                    );
                } else {
                    panic!("recovery command without a recovery entry for {event:?}: {pre:?} -> {post:?}");
                }
            }
            AuthEffect::SendRecovery { kind, .. } => match post {
                AuthState::Busy { return_to, .. } => match return_to.as_ref() {
                    FormSnapshot::Recovery { kind: expected, .. } => assert_eq!(
                        kind, expected,
                        "recovery command carries the stored kind for {event:?}: {pre:?} -> {post:?}"
                    ),
                    _ => panic!("recovery command without a stored recovery for {event:?}: {pre:?} -> {post:?}"),
                },
                _ => panic!("recovery command leaves no Busy behind for {event:?}: {pre:?} -> {post:?}"),
            },
            _ => {}
        }
    }
    // `SendLogout` leaves only through the confirm dialog (user confirmed) or a
    // retry from the failed dialog — never through cancellation or navigation — and
    // always lands in the non-cancelable logout run.
    if commands.iter().any(|c| matches!(c, Cmd::Logout)) {
        assert!(
            matches!(
                (pre, event),
                (
                    AuthState::SigningOutConfirm(_) | AuthState::SignOutNotAdmitted(_) | AuthState::SignOutFailed,
                    AuthEvent::ConfirmSignOut,
                ) | (
                    AuthState::SignOutFailed | AuthState::SignOutNotAdmitted(_),
                    AuthEvent::Retry,
                )
            ),
            "logout sends only on confirm or retry for {event:?}: {pre:?} -> {post:?}"
        );
        let expected = match (pre, event) {
            (
                AuthState::SigningOutConfirm(session) | AuthState::SignOutNotAdmitted(session),
                AuthEvent::ConfirmSignOut,
            )
            | (AuthState::SignOutNotAdmitted(session), AuthEvent::Retry) => {
                AuthState::SigningOutInProgress(ente_feature_auth::SignOutStart::First(*session))
            }
            (AuthState::SignOutFailed, AuthEvent::ConfirmSignOut | AuthEvent::Retry) => {
                AuthState::SigningOutInProgress(ente_feature_auth::SignOutStart::Retry)
            }
            _ => unreachable!("allowed logout command pair"),
        };
        assert_eq!(
            post, &expected,
            "logout send must preserve its start for {event:?}: {pre:?} -> {post:?}"
        );
    }
    if !matches!(event, AuthEvent::ResendCode) {
        assert!(
            commands.len() <= 1,
            "one transition sends at most one command for {event:?}: {pre:?} -> {post:?}"
        );
        let sent_kind = match commands.as_slice() {
            [Cmd::Send { name, .. }] => Some(*name),
            [Cmd::Logout] => Some("SendLogout"),
            _ => None,
        };
        assert_eq!(
            sent_kind,
            expected_command(pre, event),
            "wrong command kind for {event:?}: {pre:?} -> {post:?} -> {fx:?}"
        );
        let live_before = live_command_attempt(pre);
        let live_after = live_command_attempt(post);
        match (live_before, live_after) {
            (old, Some(a)) if old != Some(a) => {
                assert_eq!(
                    commands.len(),
                    1,
                    "new live attempt needs exactly one send for {event:?}: {pre:?} -> {post:?}"
                );
                assert!(
                    matches!(commands[0], Cmd::Send { attempt, .. } if attempt == a),
                    "stored attempt must match the sent command for {event:?}: {pre:?} -> {post:?}"
                );
            }
            (_, Some(_)) => assert!(
                commands.is_empty(),
                "retained attempt sends no new command for {event:?}: {pre:?} -> {post:?} -> {fx:?}"
            ),
            _ => assert!(
                commands.iter().all(|c| !matches!(c, Cmd::Send { .. })),
                "no live attempt means no send command for {event:?}: {pre:?} -> {post:?} -> {fx:?}"
            ),
        }
    }
    // A resend stores the attempt it just sent: a stale stored ID would make the real
    // acknowledgement look stale while resend stays disabled. A resend that arrives
    // while one is already in flight (or cooling down) is ignored and sends nothing.
    if matches!(event, AuthEvent::ResendCode) {
        let accepted = matches!(
            pre,
            AuthState::EmailCode {
                resend: ResendPhase::Ready | ResendPhase::Failed(_),
                ..
            }
        );
        if accepted {
            match post {
                AuthState::EmailCode {
                    resend: ResendPhase::Sending { attempt },
                    ..
                } => assert_eq!(
                    commands.as_slice(),
                    [Cmd::Send {
                        name: "SendResend",
                        attempt: *attempt
                    }],
                    "resend must send and store exactly one fresh command for {event:?}: {pre:?} -> {post:?}"
                ),
                _ => panic!("accepted resend must enter Sending for {event:?}: {pre:?} -> {post:?}"),
            }
        } else {
            assert!(
                commands.is_empty(),
                "ignored resend sends nothing for {event:?}: {pre:?} -> {post:?}"
            );
            assert!(
                fx.is_empty(),
                "ignored resend emits nothing for {event:?}: {pre:?} -> {post:?}"
            );
            assert_eq!(post, pre, "ignored resend changes nothing for {event:?}: {pre:?}");
        }
    }
    // Stale engine answers change nothing, even if the reducer wrongly emits
    // effects: an answer whose attempt is not the live command attempt is never
    // actionable. Fatal worker exits are exempt: they act regardless of attempt.
    if let Some(a) = engine_answer_attempt(event)
        && live_command_attempt(pre) != Some(a)
        && !matches!(
            event,
            AuthEvent::EngineError { error, .. } if boot_fatal(error.kind())
        )
    {
        assert!(
            fx.is_empty(),
            "stale answer emitted effects: {pre:?} + {event:?} -> {fx:?}"
        );
        assert_eq!(post, pre, "stale answer changed state: {pre:?} + {event:?}");
    }
    // (a) dropping an armed timer without its matching tick always disarms it.
    if let Some(t) = armed(pre) {
        let ticked = matches!(event, AuthEvent::ResendTick { timer } if *timer == t);
        if !ticked && armed(post) != Some(t) {
            assert!(
                fx.contains(&AuthEffect::DisarmResendCooldown),
                "lost timer {t} without Disarm: {pre:?} + {event:?} -> {post:?}"
            );
        }
    }
    // (a) `Disarm` fires while abandoning the email-code stage, or on the universal
    // fatal path (whose disarm is unconditional because the abandoned flow may hold
    // the shell's only timer). Either way the post-state must not still own the
    // timer the shell just cancelled.
    if fx.contains(&AuthEffect::DisarmResendCooldown) {
        let fatal = matches!(
            event,
            AuthEvent::EngineError { error, .. } if boot_fatal(error.kind())
        );
        assert!(
            is_email_family(pre) || fatal,
            "spurious Disarm from {pre:?} + {event:?}"
        );
        if let Some(t) = armed(pre) {
            assert_ne!(
                armed(post),
                Some(t),
                "disarmed timer still owned after {event:?}: {pre:?} -> {post:?}"
            );
        }
    }
    // (a) the resend cooldown is armed only via `EngineResendSent`; the passkey deadline is carried separately by SendPollPasskey.
    for e in fx {
        if let AuthEffect::ArmResendCooldown { timer, secs } = e {
            assert_eq!(*secs, 3);
            assert!(
                matches!(event, AuthEvent::EngineResendSent { attempt } if attempt == timer),
                "Arm without matching EngineResendSent: {pre:?} + {event:?}"
            );
            assert!(issued.contains(timer), "armed unknown timer {timer} after {event:?}");
        }
    }
    // Navigation restores all saved fields, including a cooldown that expired while busy.
    let snapshot = match (pre, event) {
        (AuthState::Failed { error, return_to }, AuthEvent::Retry | AuthEvent::Back) if retryable(error.kind()) => {
            Some(return_to)
        }
        (AuthState::RecoveryHelp { return_to, .. }, AuthEvent::Back | AuthEvent::DismissHelp) => Some(return_to),
        _ => None,
    };
    if let Some(snapshot) = snapshot {
        assert_eq!(
            post,
            &restored_form(snapshot),
            "restored form must equal saved snapshot"
        );
    }
    // (d) `SignedIn` is reachable only via a signed-in engine answer or by leaving the
    // sign-out confirm dialog.
    if matches!(post, AuthState::SignedIn(_))
        && !matches!(
            pre,
            AuthState::SignedIn(_) | AuthState::SigningOutConfirm(_) | AuthState::SignOutNotAdmitted(_)
        )
    {
        assert!(
            matches!(
                event,
                AuthEvent::EngineAuthChanged {
                    state: EngineAuthState::SignedIn { .. },
                    ..
                }
            ) || matches!(
                (pre, event),
                (
                    AuthState::Busy { return_to, .. },
                    AuthEvent::EnginePasswordChanged { .. }
                ) if matches!(return_to.as_ref(), FormSnapshot::ChangePassword { .. })
            ),
            "SignedIn from form input: {pre:?} + {event:?}"
        );
    }
    if matches!(pre, AuthState::SigningOutConfirm(_)) && matches!(post, AuthState::SignedIn(_)) {
        assert!(
            matches!(event, AuthEvent::CancelSignOut | AuthEvent::Back),
            "confirm must not sign in: {event:?}"
        );
    }
    // (a) A matching resend acknowledgement arms the shell timer for the cooldown it
    // stores (`ArmResendCooldown { timer, secs: 3 }`); without the arm no tick will
    // ever fire and resend stays disabled with no expiry.
    if let (
        AuthEvent::EngineResendSent { attempt },
        AuthState::EmailCode {
            email,
            purpose,
            resend: ResendPhase::Sending { attempt: expected },
            wrong,
        },
    ) = (event, pre)
        && expected == attempt
    {
        assert_eq!(
            post,
            &AuthState::EmailCode {
                email: email.clone(),
                purpose: *purpose,
                resend: ResendPhase::Cooldown { timer: *attempt },
                wrong: *wrong,
            },
            "matching resend acknowledgement must store the cooldown for {event:?}: {pre:?}"
        );
        assert_eq!(
            fx,
            &[
                AuthEffect::ArmResendCooldown {
                    timer: *attempt,
                    secs: 3
                },
                AuthEffect::Redraw
            ],
            "matching resend acknowledgement must arm its cooldown timer for {event:?}: {pre:?}"
        );
    }
    // (e) `OpenBrowser` only emits a passkey URL the machine already holds.
    for url in fx.iter().filter_map(|e| match e {
        AuthEffect::OpenBrowser { url } => Some(url),
        _ => None,
    }) {
        let known = if matches!(event, AuthEvent::EngineAuthChanged { attempt: Some(a), .. } if live_command_attempt(pre) == Some(*a))
        {
            passkey_urls_in_event(event)
        } else {
            passkey_urls_in_state(pre)
        };
        assert!(
            known.contains(url),
            "OpenBrowser for unknown url {} from {pre:?} + {event:?}",
            &**url
        );
    }
    // (g) single active passkey check: while `Checking`, no second poll, browser open,
    // recovery, or navigation command runs. The one exception is an `OpenBrowser` for
    // the matching poll answer itself: ending the poll to auto-enter a fresh passkey
    // challenge is not a second concurrent command. A queued deep link launches
    // exactly one follow-up, and only on its two valid triggers.
    if checking_attempt(pre).is_some() {
        let poll = checking_attempt(pre).unwrap_or(0);
        let queued = matches!(
            pre,
            AuthState::PasskeyWaiting {
                phase: PasskeyPhase::Checking {
                    deep_link_queued: true,
                    ..
                },
                ..
            }
        );
        let dequeues = queued
            && (matches!(event, AuthEvent::EnginePasskeyPending { attempt } | AuthEvent::PasskeyPollExpired { attempt } if *attempt == poll)
                || matches!(
                    event,
                    AuthEvent::EngineError { attempt: Some(a), error }
                    if *a == poll && retryable(error.kind()) && !boot_fatal(error.kind())
                ));
        if dequeues {
            match post {
                AuthState::Busy { attempt: follow, .. } => {
                    assert_ne!(
                        *follow, poll,
                        "dequeued completion mints a fresh attempt for {event:?}: {pre:?}"
                    );
                    let sends: Vec<_> = fx
                        .iter()
                        .filter_map(|e| match e {
                            AuthEffect::SendPasskeyDeepLink { attempt } => Some(*attempt),
                            _ => None,
                        })
                        .collect();
                    assert_eq!(
                        sends,
                        [*follow],
                        "queued link launches exactly one follow-up for {event:?}: {pre:?}"
                    );
                    assert!(
                        fx.contains(&AuthEffect::ClearSecrets),
                        "dequeued completion clears secrets for {event:?}: {pre:?}"
                    );
                    match (
                        fx.iter()
                            .position(|e| matches!(e, AuthEffect::SendPasskeyDeepLink { .. })),
                        fx.iter().position(|e| matches!(e, AuthEffect::ClearSecrets)),
                    ) {
                        (Some(send_at), Some(cleared_at)) => assert!(
                            send_at < cleared_at,
                            "deep link sends before its buffer is cleared for {event:?}: {fx:?}"
                        ),
                        _ => panic!("dequeued completion sends then clears for {event:?}: {pre:?} -> {post:?}"),
                    }
                }
                _ => panic!("queued link must dequeue on its trigger for {event:?}: {pre:?} -> {post:?}"),
            }
        } else {
            assert!(
                !fx.iter().any(|e| matches!(e, AuthEffect::SendPasskeyDeepLink { .. })),
                "no queued link, no follow-up for {event:?}: {pre:?} -> {fx:?}"
            );
            // A deep link that arrives while checking queues itself on the live poll —
            // whether or not one is already queued — without disturbing the attempt.
            if let (
                AuthState::PasskeyWaiting {
                    phase: PasskeyPhase::Checking { attempt, .. },
                    prior,
                },
                AuthEvent::PasskeyDeepLinkArrived,
            ) = (pre, event)
            {
                assert_eq!(
                    post,
                    &AuthState::PasskeyWaiting {
                        prior: prior.clone(),
                        phase: PasskeyPhase::Checking {
                            attempt: *attempt,
                            deep_link_queued: true
                        },
                    },
                    "deep link keeps the active poll queued for {event:?}: {pre:?}"
                );
                assert_eq!(
                    fx,
                    &[AuthEffect::Redraw],
                    "queueing a deep link redraws once for {event:?}: {pre:?}"
                );
            }
            if let (
                AuthState::PasskeyWaiting {
                    phase: PasskeyPhase::Checking { attempt, .. },
                    prior,
                },
                AuthEvent::EnginePasskeyPending { attempt: pending },
            ) = (pre, event)
                && pending == attempt
            {
                assert_eq!(
                    post,
                    &AuthState::PasskeyWaiting {
                        prior: prior.clone(),
                        phase: PasskeyPhase::Stalled,
                    },
                    "matching pending with no queued link stalls for {event:?}: {pre:?}"
                );
                // reason: entering `Stalled` is a state change, so it redraws once;
                // staying `Checking` would emit nothing.
                assert_eq!(
                    fx,
                    &[AuthEffect::RetirePasskeyPoll { attempt: *attempt }, AuthEffect::Redraw],
                    "stalling redraws once for {event:?}: {pre:?}"
                );
            }
        }
        // Navigation and repeat commands never disturb the in-flight poll: the state
        // stays `Checking` with its attempt intact and emits nothing.
        if matches!(
            event,
            AuthEvent::Back
                | AuthEvent::Restart
                | AuthEvent::OpenPasskey
                | AuthEvent::CheckPasskeyStatus
                | AuthEvent::RecoverTwoFactor(_)
        ) {
            assert_eq!(post, pre, "navigation keeps the active poll for {event:?}: {pre:?}");
            assert!(
                fx.is_empty(),
                "navigation during Checking emits nothing for {event:?}: {pre:?}"
            );
        }
        let answered = matches!(
            event,
            AuthEvent::EngineAuthChanged { attempt: Some(a), .. }
            if Some(*a) == checking_attempt(pre)
        );
        for e in fx {
            if answered && matches!(e, AuthEffect::OpenBrowser { .. }) {
                assert_ne!(
                    live_command_attempt(post),
                    Some(poll),
                    "fresh challenge must release the old poll"
                );
                continue;
            }
            assert!(
                !matches!(
                    e,
                    AuthEffect::SendPollPasskey { .. }
                        | AuthEffect::SendCode { .. }
                        | AuthEffect::SendPassword { .. }
                        | AuthEffect::SendResend { .. }
                        | AuthEffect::SendRecovery { .. }
                        | AuthEffect::SendStartAccountRecovery { .. }
                        | AuthEffect::SendStartTwoFactorRecovery { .. }
                        | AuthEffect::SendLoginStart { .. }
                        | AuthEffect::SendLogout
                        | AuthEffect::RestartEngine
                        | AuthEffect::ArmResendCooldown { .. }
                        | AuthEffect::OpenBrowser { .. }
                ),
                "second command while Checking: {e:?} from {pre:?} + {event:?}"
            );
        }
    }
    check_poll_lifetime(pre, event, post, fx);
    // A matching `ResendTick` advances the armed cooldown, decided from the pre-state
    // and timer first: silently to `Ready` inside `Busy`/`Failed`, or to `Ready` with a
    // redraw on the `EmailCode` screen itself (`docs/design/auth.md` §3.1). A different
    // timer id is a stale no-op. Anything else that emits nothing must also change
    // nothing (idle is zero frames).
    if let AuthEvent::ResendTick { timer } = event {
        let matched = match pre {
            AuthState::EmailCode {
                resend: ResendPhase::Cooldown { timer: armed },
                ..
            } => armed == timer,
            _ => ticked(pre, *timer).is_some(),
        };
        if matched {
            if let Some(expected) = ticked(pre, *timer) {
                assert_eq!(
                    post, &expected,
                    "matching tick must advance the cooldown for {event:?}: {pre:?}"
                );
                assert!(
                    fx.is_empty(),
                    "matching tick in Busy/Failed emits nothing for {event:?}: {pre:?}"
                );
            } else if let (
                AuthState::EmailCode {
                    email: email_before,
                    purpose: purpose_before,
                    wrong: wrong_before,
                    ..
                },
                AuthState::EmailCode {
                    email: email_after,
                    purpose: purpose_after,
                    resend: ResendPhase::Ready,
                    wrong: wrong_after,
                },
            ) = (pre, post)
            {
                assert_eq!(
                    (email_before, purpose_before, wrong_before),
                    (email_after, purpose_after, wrong_after),
                    "matching EmailCode tick must only reset the cooldown for {event:?}"
                );
                assert_eq!(
                    fx,
                    &[AuthEffect::Redraw],
                    "matching EmailCode tick redraws once for {event:?}"
                );
            } else {
                panic!("matching tick must advance the cooldown for {event:?}: {pre:?} -> {post:?}");
            }
        } else {
            assert!(
                fx.is_empty(),
                "stale tick must emit nothing for {event:?}: {pre:?} -> {post:?}"
            );
            assert_eq!(post, pre, "stale tick must change nothing for {event:?}: {pre:?}");
        }
    } else if fx.is_empty() {
        assert_eq!(
            post, pre,
            "empty effects must leave state unchanged for {event:?}: {pre:?} -> {post:?}"
        );
    }
}
