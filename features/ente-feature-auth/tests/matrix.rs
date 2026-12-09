#![forbid(unsafe_code)]

//! Total transition test: every `AuthState` × every `AuthEvent` runs without
//! panicking (§3.1.1), and every documented ignored cell is a no-op (state unchanged,
//! zero effects — idle stays at zero frames).

use ente_feature_auth::{
    AuthEffect, AuthError, AuthErrorKind, AuthEvent, AuthState, EmailField, EngineAuthState, FlowPurpose, FormSnapshot,
    IdleResend, PasskeyPhase, RecoveryKind, RecoveryOrigin, SecondFactorMethods, SecondFactorOptions, SignOutStart,
    SignedInSession, TwoFactorKind, step,
};

fn fixture_passkey(url: &str) -> ente_sync::auth::PasskeyUrl {
    match ente_sync::auth::PasskeyUrl::parse(url.into()) {
        Some(url) => url,
        None => panic!("fixture passkey url"),
    }
}

fn opts(factors: SecondFactorMethods) -> SecondFactorOptions {
    SecondFactorOptions {
        email: "user@example.com".into(),
        purpose: FlowPurpose::Login,
        factors,
    }
}

fn states() -> Vec<AuthState> {
    let email = EmailField::unchecked("user@example.com".into());
    let email_snap = FormSnapshot::Email(email.clone());
    let totp = opts(SecondFactorMethods::TotpOnly);
    let passkey = opts(SecondFactorMethods::PasskeyOnly {
        url: fixture_passkey("https://accounts.ente.io/passkeys/verify?s=y"),
    });
    let both = opts(SecondFactorMethods::Both {
        passkey_url: fixture_passkey("https://accounts.ente.io/passkeys/verify?s=x"),
    });
    let session = SignedInSession {
        user_id: 7,
        resumed: false,
        storage: None,
    };
    vec![
        AuthState::Booting,
        AuthState::Email(email),
        AuthState::EmailCode {
            email: "user@example.com".into(),
            purpose: FlowPurpose::Login,
            resend: ente_feature_auth::ResendPhase::Ready,
            wrong: 0,
        },
        AuthState::EmailCode {
            email: "user@example.com".into(),
            purpose: FlowPurpose::Login,
            resend: ente_feature_auth::ResendPhase::Sending { attempt: 9 },
            wrong: 0,
        },
        AuthState::EmailCode {
            email: "user@example.com".into(),
            purpose: FlowPurpose::Login,
            resend: ente_feature_auth::ResendPhase::Cooldown { timer: 9 },
            wrong: 1,
        },
        AuthState::EmailCode {
            email: "user@example.com".into(),
            purpose: FlowPurpose::Login,
            resend: ente_feature_auth::ResendPhase::Failed(AuthErrorKind::NetworkUnavailable),
            wrong: 2,
        },
        AuthState::Password {
            email: "user@example.com".into(),
        },
        AuthState::SecondFactor(totp.clone()),
        AuthState::SecondFactor(passkey.clone()),
        AuthState::SecondFactor(both.clone()),
        AuthState::PasskeyWaiting {
            prior: both.clone(),
            phase: PasskeyPhase::Waiting,
        },
        AuthState::PasskeyWaiting {
            prior: both.clone(),
            phase: PasskeyPhase::Checking {
                attempt: 9,
                deep_link_queued: false,
            },
        },
        AuthState::PasskeyWaiting {
            prior: both.clone(),
            phase: PasskeyPhase::Stalled,
        },
        AuthState::Recovery {
            email: "user@example.com".into(),
            kind: RecoveryKind::Account,
            origin: RecoveryOrigin::Password {
                email: "user@example.com".into(),
            },
        },
        AuthState::RecoveryHelp {
            kind: RecoveryKind::TwoFactor(TwoFactorKind::Totp),
            return_to: Box::new(FormSnapshot::Recovery {
                email: "user@example.com".into(),
                kind: RecoveryKind::TwoFactor(TwoFactorKind::Totp),
                origin: RecoveryOrigin::SecondFactor(totp.clone()),
            }),
        },
        AuthState::ChangePassword {
            email: "user@example.com".into(),
            session,
        },
        AuthState::Busy {
            attempt: 9,
            return_to: Box::new(FormSnapshot::EmailCode {
                email: "user@example.com".into(),
                purpose: FlowPurpose::Login,
                resend: IdleResend::Cooldown { timer: 8 },
                wrong: 1,
            }),
        },
        AuthState::Failed {
            error: AuthError::new(AuthErrorKind::IncorrectTotp),
            return_to: Box::new(FormSnapshot::SecondFactor(totp)),
        },
        AuthState::Failed {
            error: AuthError::new(AuthErrorKind::SessionExpired),
            return_to: Box::new(email_snap),
        },
        AuthState::SignedIn(session),
        AuthState::SigningOutConfirm(session),
        AuthState::SigningOutInProgress(SignOutStart::First(session)),
        AuthState::SignOutNotAdmitted(session),
        AuthState::SignOutFailed,
        AuthState::BootFailed {
            error: AuthError::new(AuthErrorKind::EngineFatal),
        },
    ]
}

fn events() -> Vec<AuthEvent> {
    let signed_out = EngineAuthState::SignedOut;
    vec![
        AuthEvent::EngineAuthChanged {
            attempt: None,
            state: signed_out.clone(),
        },
        AuthEvent::EngineAuthChanged {
            attempt: None,
            state: EngineAuthState::SignedIn {
                user_id: 7,
                resumed: true,
            },
        },
        AuthEvent::EngineAuthChanged {
            attempt: None,
            state: EngineAuthState::SignOutFailed,
        },
        AuthEvent::EngineAuthChanged {
            attempt: Some(999),
            state: signed_out,
        },
        AuthEvent::EngineAuthChanged {
            attempt: Some(9),
            state: EngineAuthState::Password {
                email: "user@example.com".into(),
            },
        },
        AuthEvent::EngineResendSent { attempt: 999 },
        AuthEvent::EngineResendSent { attempt: 9 },
        AuthEvent::EnginePasskeyPending { attempt: 999 },
        AuthEvent::EnginePasskeyPending { attempt: 9 },
        AuthEvent::PasskeyPollExpired { attempt: 9 },
        AuthEvent::PasskeyPollExpired { attempt: 999 },
        AuthEvent::EngineTwoFactorRecoveryReady {
            attempt: 999,
            kind: TwoFactorKind::Totp,
        },
        AuthEvent::EngineTwoFactorRecoveryReady {
            attempt: 9,
            kind: TwoFactorKind::Passkey,
        },
        AuthEvent::EngineError {
            attempt: None,
            error: AuthError::new(AuthErrorKind::EngineFatal),
        },
        AuthEvent::EngineError {
            attempt: None,
            error: AuthError::new(AuthErrorKind::NetworkUnavailable),
        },
        AuthEvent::EngineError {
            attempt: Some(999),
            error: AuthError::new(AuthErrorKind::NetworkUnavailable),
        },
        AuthEvent::EngineError {
            attempt: Some(9),
            error: AuthError::new(AuthErrorKind::IncorrectTotp),
        },
        AuthEvent::EnginePasswordChanged { attempt: 999 },
        AuthEvent::EnginePasswordChanged { attempt: 9 },
        AuthEvent::SessionStorage(ente_sync::CredentialStorage::MemoryOnly),
        AuthEvent::EditEmail("user@example.com".into()),
        AuthEvent::SubmitEmail,
        AuthEvent::SubmitCode { is_six_digits: true },
        AuthEvent::SubmitCode { is_six_digits: false },
        AuthEvent::SubmitPassword { non_empty: true },
        AuthEvent::SubmitPassword { non_empty: false },
        AuthEvent::SubmitNewPassword { non_empty: true },
        AuthEvent::SubmitNewPassword { non_empty: false },
        AuthEvent::ResendCode,
        AuthEvent::ResendTick { timer: 999 },
        AuthEvent::ResendTick { timer: 9 },
        AuthEvent::OpenPasskey,
        AuthEvent::CheckPasskeyStatus,
        AuthEvent::PasskeyDeepLinkArrived,
        AuthEvent::RecoverAccount,
        AuthEvent::RecoverTwoFactor(TwoFactorKind::Totp),
        AuthEvent::RecoverTwoFactor(TwoFactorKind::Passkey),
        AuthEvent::SubmitRecovery { non_empty: true },
        AuthEvent::SubmitRecovery { non_empty: false },
        AuthEvent::ShowNoRecoveryKeyHelp,
        AuthEvent::DismissHelp,
        AuthEvent::Back,
        AuthEvent::Retry,
        AuthEvent::Restart,
        AuthEvent::RequestSignOut,
        AuthEvent::ConfirmSignOut,
        AuthEvent::CancelSignOut,
        AuthEvent::LogoutNotAdmitted,
    ]
}

/// (state index, event index) cells that must be explicit no-ops. Indexes into
/// `states()` / `events()` above; the test resolves them so a reorder fails loudly.
fn ignored_cells() -> Vec<(&'static str, &'static str)> {
    vec![
        ("Booting", "SubmitEmail"),
        ("Booting", "SubmitCode true"),
        ("Booting", "SessionStorage"),
        ("Booting", "Retry"),
        ("Booting", "Restart"),
        ("Booting", "RequestSignOut"),
        ("Email", "SubmitCode true"),
        ("Email", "Retry"),
        ("Email", "SessionStorage"),
        ("Email", "EngineError None NetworkUnavailable"),
        ("EmailCode Ready", "ResendTick 999"),
        ("EmailCode Sending", "SubmitCode true"),
        ("EmailCode Sending", "SubmitCode false"),
        ("EmailCode Sending", "ResendCode"),
        ("EmailCode Sending", "EngineResendSent 999"),
        ("EmailCode Sending", "EngineError Some(999) NetworkUnavailable"),
        ("EmailCode Cooldown", "ResendCode"),
        ("EmailCode Cooldown", "ResendTick 999"),
        ("Password", "SubmitCode true"),
        ("Password", "Retry"),
        ("Password", "RecoverTwoFactor Totp"),
        ("SecondFactor TotpOnly", "OpenPasskey"),
        ("SecondFactor TotpOnly", "RecoverTwoFactor Passkey"),
        ("SecondFactor PasskeyOnly", "SubmitCode true"),
        ("SecondFactor Both", "RecoverAccount"),
        ("PasskeyWaiting Checking", "Back"),
        ("PasskeyWaiting Checking", "Restart"),
        ("PasskeyWaiting Checking", "OpenPasskey"),
        ("PasskeyWaiting Checking", "CheckPasskeyStatus"),
        ("PasskeyWaiting Checking", "RecoverTwoFactor Passkey"),
        ("PasskeyWaiting Checking", "EngineAuthChanged Some(999) SignedOut"),
        ("PasskeyWaiting Checking", "EnginePasskeyPending 999"),
        ("PasskeyWaiting Checking", "EngineError Some(999) NetworkUnavailable"),
        ("PasskeyWaiting Waiting", "RecoverTwoFactor Totp"),
        ("PasskeyWaiting Waiting", "SubmitCode true"),
        ("Recovery", "DismissHelp"),
        ("Recovery", "Retry"),
        ("RecoveryHelp", "SubmitRecovery true"),
        ("RecoveryHelp", "SubmitRecovery false"),
        ("RecoveryHelp", "Retry"),
        ("RecoveryHelp", "ResendTick 9"),
        ("ChangePassword", "SubmitEmail"),
        ("ChangePassword", "SubmitCode true"),
        ("ChangePassword", "SubmitRecovery true"),
        ("ChangePassword", "EnginePasswordChanged 999"),
        ("ChangePassword", "Back"),
        ("ChangePassword", "Retry"),
        ("ChangePassword", "RequestSignOut"),
        ("Busy", "Back"),
        ("Busy", "Retry"),
        ("Busy", "Restart"),
        ("Busy", "SessionStorage"),
        ("Busy", "SubmitEmail"),
        ("Busy", "EngineAuthChanged Some(999) SignedOut"),
        ("Busy", "EngineError Some(999) NetworkUnavailable"),
        ("Busy", "ResendTick 999"),
        ("Failed retryable", "RequestSignOut"),
        ("Failed retryable", "SubmitEmail"),
        ("Failed retryable", "SessionStorage"),
        ("Failed fatal", "Retry"),
        ("SignedIn", "Back"),
        ("SignedIn", "Retry"),
        ("SignedIn", "Restart"),
        ("SignedIn", "SubmitEmail"),
        ("SignedIn", "ConfirmSignOut"),
        ("SignedIn", "CancelSignOut"),
        ("SignedIn", "EngineAuthChanged Some(999) SignedOut"),
        ("SigningOutConfirm", "Restart"),
        ("SigningOutConfirm", "Retry"),
        ("SigningOutConfirm", "RequestSignOut"),
        ("SigningOutInProgress", "ConfirmSignOut"),
        ("SigningOutInProgress", "Back"),
        ("SigningOutInProgress", "Restart"),
        ("SigningOutInProgress", "Retry"),
        ("SigningOutInProgress", "SessionStorage"),
        ("SigningOutInProgress", "EngineError None NetworkUnavailable"),
        ("SigningOutInProgress", "SubmitEmail"),
        ("SignOutFailed", "Back"),
        ("SignOutFailed", "Restart"),
        ("SignOutFailed", "SessionStorage"),
        ("SignOutFailed", "EngineAuthChanged None SignedOut"),
        ("SignOutFailed", "SubmitEmail"),
        ("SignOutNotAdmitted", "RequestSignOut"),
        ("SignOutNotAdmitted", "SubmitEmail"),
        ("SignOutNotAdmitted", "Restart"),
        ("BootFailed", "Retry"),
        ("BootFailed", "Back"),
        ("BootFailed", "SubmitEmail"),
        ("BootFailed", "RequestSignOut"),
        ("BootFailed", "EngineError None EngineFatal"),
        ("BootFailed", "Restart"),
    ]
}

fn state_name(s: &AuthState) -> &'static str {
    match s {
        AuthState::Booting => "Booting",
        AuthState::Email(_) => "Email",
        AuthState::EmailCode { resend, .. } => match resend {
            ente_feature_auth::ResendPhase::Ready => "EmailCode Ready",
            ente_feature_auth::ResendPhase::Sending { .. } => "EmailCode Sending",
            ente_feature_auth::ResendPhase::Cooldown { .. } => "EmailCode Cooldown",
            ente_feature_auth::ResendPhase::Failed(_) => "EmailCode Failed",
        },
        AuthState::Password { .. } => "Password",
        AuthState::SecondFactor(o) => match o.factors {
            SecondFactorMethods::TotpOnly => "SecondFactor TotpOnly",
            SecondFactorMethods::PasskeyOnly { .. } => "SecondFactor PasskeyOnly",
            SecondFactorMethods::Both { .. } => "SecondFactor Both",
        },
        AuthState::PasskeyWaiting { phase, .. } => match phase {
            PasskeyPhase::Waiting => "PasskeyWaiting Waiting",
            PasskeyPhase::Checking { .. } => "PasskeyWaiting Checking",
            PasskeyPhase::Stalled => "PasskeyWaiting Stalled",
        },
        AuthState::Recovery { .. } => "Recovery",
        AuthState::RecoveryHelp { .. } => "RecoveryHelp",
        AuthState::ChangePassword { .. } => "ChangePassword",
        AuthState::Busy { .. } => "Busy",
        AuthState::Failed { error, .. } if error.retryable() => "Failed retryable",
        AuthState::Failed { .. } => "Failed fatal",
        AuthState::SignedIn(_) => "SignedIn",
        AuthState::SigningOutConfirm(_) => "SigningOutConfirm",
        AuthState::SigningOutInProgress(_) => "SigningOutInProgress",
        AuthState::SignOutNotAdmitted(_) => "SignOutNotAdmitted",
        AuthState::SignOutFailed => "SignOutFailed",
        AuthState::BootFailed { .. } => "BootFailed",
    }
}

fn event_name(e: &AuthEvent) -> String {
    match e {
        AuthEvent::EngineAuthChanged { attempt, state } => {
            let a = match attempt {
                None => "None".to_string(),
                Some(n) => format!("Some({n})"),
            };
            let s = match state {
                EngineAuthState::SignedOut => "SignedOut",
                EngineAuthState::SignedIn { .. } => "SignedIn",
                EngineAuthState::SignOutFailed => "SignOutFailed",
                EngineAuthState::Password { .. } => "Password",
                EngineAuthState::EmailCode { .. } => "EmailCode",
                EngineAuthState::SecondFactor(_) => "SecondFactor",
                EngineAuthState::AccountRecoveryReady { .. } => "AccountRecoveryReady",
            };
            format!("EngineAuthChanged {a} {s}")
        }
        AuthEvent::EngineResendSent { attempt } => format!("EngineResendSent {attempt}"),
        AuthEvent::EnginePasskeyPending { attempt } => format!("EnginePasskeyPending {attempt}"),
        AuthEvent::EngineTwoFactorRecoveryReady { attempt, kind } => {
            format!("EngineTwoFactorRecoveryReady {attempt} {kind:?}")
        }
        AuthEvent::EngineError { attempt, error } => {
            let a = match attempt {
                None => "None".to_string(),
                Some(n) => format!("Some({n})"),
            };
            format!("EngineError {a} {:?}", error.kind())
        }
        AuthEvent::SubmitCode { is_six_digits: true } => "SubmitCode true".into(),
        AuthEvent::SubmitCode { is_six_digits: false } => "SubmitCode false".into(),
        AuthEvent::SubmitPassword { .. } => "SubmitPassword".into(),
        AuthEvent::SubmitNewPassword { non_empty: true } => "SubmitNewPassword true".into(),
        AuthEvent::SubmitNewPassword { non_empty: false } => "SubmitNewPassword false".into(),
        AuthEvent::EnginePasswordChanged { attempt } => format!("EnginePasswordChanged {attempt}"),
        AuthEvent::ResendTick { timer } => format!("ResendTick {timer}"),
        AuthEvent::RecoverTwoFactor(k) => format!("RecoverTwoFactor {k:?}"),
        AuthEvent::SubmitRecovery { non_empty: true } => "SubmitRecovery true".into(),
        AuthEvent::SubmitRecovery { non_empty: false } => "SubmitRecovery false".into(),
        AuthEvent::SessionStorage(_) => "SessionStorage".into(),
        other => format!("{other:?}"),
    }
}

#[test]
fn total_matrix_runs_without_panicking() {
    let all = states();
    let events = events();
    // reason: every pair is written out in `step`, so this only guards future edits
    // against panics, not against silent behaviour change (unit tests pin behaviour).
    let mut ran = 0;
    for state in &all {
        for event in &events {
            let mut s = state.clone();
            let _ = step(&mut s, event.clone());
            ran += 1;
        }
    }
    assert_eq!(ran, all.len() * events.len());
    assert_eq!(events.len(), 48, "event list must cover all 30 variants");
    // reason: the count alone cannot prove coverage — a swapped fixture keeps the
    // number. Name the fixtures this matrix must contain so a deletion fails loudly.
    assert!(
        all.iter().any(|s| state_name(s) == "EmailCode Failed"),
        "matrix state fixture missing: EmailCode Failed"
    );
    for name in [
        "EngineTwoFactorRecoveryReady 9 Passkey",
        "EngineTwoFactorRecoveryReady 999 Totp",
    ] {
        assert!(
            events.iter().any(|e| event_name(e) == name),
            "matrix event fixture missing: {name}"
        );
    }
}

#[test]
fn ignored_cells_are_no_ops() {
    let all = states();
    let all_events = events();
    let names: Vec<String> = all_events.iter().map(event_name).collect();
    let find_event = |want: &str| {
        names
            .iter()
            .position(|n| n == want)
            .unwrap_or_else(|| panic!("event {want} missing; have: {names:?}"))
    };
    let mut checked = 0;
    for (state_want, event_want) in ignored_cells() {
        // `Restart` on `BootFailed` is active (not a no-op); it is listed to pin the
        // exception visibly and is skipped here.
        if state_want == "BootFailed" && event_want == "Restart" {
            continue;
        }
        let state = all
            .iter()
            .find(|s| state_name(s) == state_want)
            .unwrap_or_else(|| panic!("state {state_want} missing"));
        let event = &all_events[find_event(event_want)];
        let mut s = state.clone();
        let fx: Vec<AuthEffect> = step(&mut s, event.clone());
        assert_eq!(s, *state, "{state_want} + {event_want} changed state");
        if matches!(event, AuthEvent::PasskeyDeepLinkArrived) {
            assert_eq!(fx, [AuthEffect::DropDeepLink]);
        } else {
            assert!(fx.is_empty(), "{state_want} + {event_want} emitted {fx:?}");
        }
        checked += 1;
    }
    assert!(checked > 70, "ignored-cell list shrank to {checked}");
}

#[test]
fn boot_failed_restart_is_the_only_action() {
    let failed = AuthState::BootFailed {
        error: AuthError::new(AuthErrorKind::EngineFatal),
    };
    let mut s = failed.clone();
    let fx = step(&mut s, AuthEvent::Restart);
    assert_eq!(s, AuthState::Booting);
    assert!(fx.contains(&AuthEffect::RestartEngine));
    assert!(fx.contains(&AuthEffect::Redraw));
}

#[test]
fn ignored_deep_links_drop_only_their_payload_without_redrawing() {
    for before in states() {
        if matches!(before, AuthState::PasskeyWaiting { .. }) {
            continue;
        }
        let mut after = before.clone();
        assert_eq!(
            step(&mut after, AuthEvent::PasskeyDeepLinkArrived),
            [AuthEffect::DropDeepLink]
        );
        assert_eq!(after, before);
    }
}
