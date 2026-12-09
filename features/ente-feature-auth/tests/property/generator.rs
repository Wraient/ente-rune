#![forbid(unsafe_code)]

//! Deterministic generators for the auth property walks (review-checklist 18-20).
//!
use ente_feature_auth::{
    Attempt, AuthError, AuthErrorKind, AuthEvent, AuthState, EngineAuthState, FlowPurpose, PasskeyPhase, ResendPhase,
    SecondFactorMethods, SecondFactorOptions, TwoFactorKind,
};
use ente_sync::CredentialStorage;

fn fixture_passkey(url: &str) -> ente_sync::auth::PasskeyUrl {
    match ente_sync::auth::PasskeyUrl::parse(url.into()) {
        Some(url) => url,
        None => panic!("fixture passkey url"),
    }
}

pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }
    pub fn draw(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    pub fn below(&mut self, n: u64) -> u64 {
        debug_assert!(n > 0);
        self.draw() % n
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        let i = self.below(items.len() as u64) as usize;
        &items[i]
    }
}

pub const EMAILS: [&str; 5] = ["", "not-an-email", "user@example.com", "a@b.co", "x@y.z"];

pub fn email_opts(rng: &mut Rng, purpose: FlowPurpose) -> SecondFactorOptions {
    let factors = match rng.below(3) {
        0 => SecondFactorMethods::TotpOnly,
        1 => SecondFactorMethods::PasskeyOnly {
            url: fixture_passkey("https://accounts.ente.io/passkeys/verify?s=p"),
        },
        _ => SecondFactorMethods::Both {
            passkey_url: fixture_passkey("https://accounts.ente.io/passkeys/verify?s=b"),
        },
    };
    SecondFactorOptions {
        email: (*rng.pick(&EMAILS)).into(),
        purpose,
        factors,
    }
}

pub fn engine_state(rng: &mut Rng, email: &str) -> EngineAuthState {
    match rng.below(7) {
        0 => EngineAuthState::SignedOut,
        1 => EngineAuthState::EmailCode {
            email: email.into(),
            purpose: if rng.below(2) == 0 {
                FlowPurpose::Login
            } else {
                FlowPurpose::AccountRecovery
            },
        },
        2 => EngineAuthState::Password { email: email.into() },
        3 => {
            let purpose = if rng.below(2) == 0 {
                FlowPurpose::Login
            } else {
                FlowPurpose::AccountRecovery
            };
            EngineAuthState::SecondFactor(email_opts(rng, purpose))
        }
        4 => EngineAuthState::AccountRecoveryReady { email: email.into() },
        5 => EngineAuthState::SignedIn {
            user_id: 7,
            resumed: rng.below(2) == 0,
        },
        _ => EngineAuthState::SignOutFailed,
    }
}

pub fn error_kind(rng: &mut Rng) -> AuthErrorKind {
    match rng.below(20) {
        0 => AuthErrorKind::IncorrectEmailCode,
        1 => AuthErrorKind::IncorrectTotp,
        2 => AuthErrorKind::IncorrectPassword,
        3 => AuthErrorKind::NetworkUnavailable,
        4 => AuthErrorKind::Transient,
        5 => AuthErrorKind::SessionExpired,
        6 => AuthErrorKind::TotpRateLimited,
        7 => AuthErrorKind::SaveFailed,
        8 => AuthErrorKind::EngineFatal,
        9 => AuthErrorKind::EmailCodeExpired,
        10 => AuthErrorKind::EmailRateLimited,
        11 => AuthErrorKind::TwoFactorRecoveryNotConfigured,
        12 => AuthErrorKind::IncorrectRecoveryKey,
        13 => AuthErrorKind::NotRegistered,
        14 => AuthErrorKind::SignupIncomplete,
        15 => AuthErrorKind::Unsupported,
        16 => AuthErrorKind::AlreadyRunning,
        17 => AuthErrorKind::PasswordGenerationFailed,
        18 => AuthErrorKind::PasswordChangeFailed,
        _ => AuthErrorKind::KeyDerivationFailed,
    }
}

/// The attempt the event answers: usually the live one (exercises the transition),
/// sometimes stale (exercises the no-op path).
pub fn answer_for(rng: &mut Rng, state: &AuthState, issued: &[Attempt]) -> Option<Attempt> {
    let live = match state {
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
    };
    match (live, rng.below(10)) {
        (Some(a), 0..=6) => Some(a),
        (Some(_), 7) => Some(fabricated_attempt(rng, issued)),
        (Some(a), 8) => {
            let older: Vec<_> = issued.iter().copied().filter(|id| *id != a).collect();
            if older.is_empty() {
                Some(a.saturating_sub(1))
            } else {
                Some(*rng.pick(&older))
            }
        }
        (Some(_), _) => Some(fabricated_attempt(rng, issued)),
        (None, 0..=3) => None,
        (None, 4..=6) if !issued.is_empty() => Some(*rng.pick(issued)),
        (None, _) => Some(fabricated_attempt(rng, issued)),
    }
}

fn fabricated_attempt(rng: &mut Rng, issued: &[Attempt]) -> Attempt {
    let mut candidate = rng.draw().max(1);
    while issued.contains(&candidate) {
        candidate = candidate.wrapping_add(1).max(1);
    }
    candidate
}

pub fn random_event(rng: &mut Rng, state: &AuthState, shell_timer: Option<Attempt>, issued: &[Attempt]) -> AuthEvent {
    let email: String = (*rng.pick(&EMAILS)).into();
    match rng.below(30) {
        0 => {
            if rng.below(4) == 0 {
                AuthEvent::EngineAuthChanged {
                    attempt: None,
                    state: EngineAuthState::SignedIn {
                        user_id: 7,
                        resumed: true,
                    },
                }
            } else {
                let mut answer = engine_state(rng, &email);
                if let EngineAuthState::SecondFactor(opts) = &mut answer {
                    use ente_feature_auth::{FormSnapshot, RecoveryKind, RecoveryOrigin};
                    let purpose = match state {
                        AuthState::Busy { return_to, .. } => match &**return_to {
                            FormSnapshot::EmailCode { purpose, .. } => *purpose,
                            FormSnapshot::SecondFactor(opts) | FormSnapshot::PasskeyWaiting { prior: opts, .. } => {
                                opts.purpose
                            }
                            FormSnapshot::Recovery {
                                kind: RecoveryKind::Account,
                                ..
                            } => FlowPurpose::AccountRecovery,
                            FormSnapshot::Recovery {
                                origin:
                                    RecoveryOrigin::SecondFactor(opts) | RecoveryOrigin::PasskeyWaiting { prior: opts, .. },
                                ..
                            } => opts.purpose,
                            FormSnapshot::Email(_) | FormSnapshot::Password { .. } | FormSnapshot::Recovery { .. } => {
                                FlowPurpose::Login
                            }
                            // reason: the reset form never answers a login challenge.
                            FormSnapshot::ChangePassword { .. } => FlowPurpose::AccountRecovery,
                        },
                        AuthState::PasskeyWaiting { prior, .. } | AuthState::SecondFactor(prior) => prior.purpose,
                        AuthState::EmailCode { purpose, .. } => *purpose,
                        _ => opts.purpose,
                    };
                    opts.purpose = purpose;
                }
                AuthEvent::EngineAuthChanged {
                    attempt: answer_for(rng, state, issued),
                    state: answer,
                }
            }
        }
        1 => AuthEvent::EngineResendSent {
            attempt: answer_for(rng, state, issued).unwrap_or(999),
        },
        2 => AuthEvent::EnginePasskeyPending {
            attempt: answer_for(rng, state, issued).unwrap_or(999),
        },
        3 => AuthEvent::EngineTwoFactorRecoveryReady {
            attempt: answer_for(rng, state, issued).unwrap_or(999),
            kind: if rng.below(2) == 0 {
                TwoFactorKind::Totp
            } else {
                TwoFactorKind::Passkey
            },
        },
        4 => AuthEvent::EngineError {
            attempt: answer_for(rng, state, issued),
            error: AuthError::new(error_kind(rng)),
        },
        5 => AuthEvent::SessionStorage(CredentialStorage::MemoryOnly),
        6 => AuthEvent::EditEmail(email),
        7 => AuthEvent::SubmitEmail,
        8 => AuthEvent::SubmitCode {
            is_six_digits: rng.below(2) == 0,
        },
        9 => AuthEvent::SubmitPassword {
            non_empty: rng.below(2) == 0,
        },
        10 => AuthEvent::ResendCode,
        11 => {
            // reason: half the ticks aim at the live armed timer (when one is tracked)
            // so restored cooldowns actually expire; the rest use a timer ID guaranteed
            // to differ from the armed one, so the stale branch never coincides with
            // expiry. `shell_timer` is the walk's independent record, never read from
            // the reducer.
            let timer = match (shell_timer, rng.below(2)) {
                (Some(t), 0) => t,
                _ => {
                    let a = answer_for(rng, state, issued).unwrap_or(999);
                    match shell_timer {
                        Some(t) if a == t => t.wrapping_add(1),
                        _ => a,
                    }
                }
            };
            AuthEvent::ResendTick { timer }
        }
        12 => AuthEvent::OpenPasskey,
        13 => AuthEvent::CheckPasskeyStatus,
        14 => AuthEvent::PasskeyDeepLinkArrived,
        15 => AuthEvent::RecoverAccount,
        16 => AuthEvent::RecoverTwoFactor(if rng.below(2) == 0 {
            TwoFactorKind::Totp
        } else {
            TwoFactorKind::Passkey
        }),
        17 => AuthEvent::SubmitRecovery {
            non_empty: rng.below(2) == 0,
        },
        18 => AuthEvent::ShowNoRecoveryKeyHelp,
        19 => AuthEvent::DismissHelp,
        20 => AuthEvent::Back,
        21 => AuthEvent::Retry,
        22 => AuthEvent::Restart,
        23 => AuthEvent::RequestSignOut,
        24 => AuthEvent::ConfirmSignOut,
        25 => AuthEvent::CancelSignOut,
        26 => AuthEvent::LogoutNotAdmitted,
        27 => AuthEvent::EnginePasswordChanged {
            attempt: answer_for(rng, state, issued).unwrap_or(999),
        },
        28 => AuthEvent::SubmitNewPassword {
            non_empty: rng.below(2) == 0,
        },
        _ => AuthEvent::PasskeyPollExpired {
            attempt: answer_for(rng, state, issued).unwrap_or(999),
        },
    }
}

// ---- independent oracle: re-derived from the public types, not the machine's helpers ----
