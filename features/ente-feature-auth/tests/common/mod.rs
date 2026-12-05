//! Shared fixtures for the auth transition tests (unit behaviour, no I/O).

#![forbid(unsafe_code)]

use ente_feature_auth::{
    AuthEffect, AuthEvent, AuthState, EmailField, FlowPurpose, FormSnapshot, SecondFactorMethods, SecondFactorOptions,
    SignedInSession,
};

fn fixture_passkey(url: &str) -> ente_sync::auth::PasskeyUrl {
    match ente_sync::auth::PasskeyUrl::parse(url.into()) {
        Some(url) => url,
        None => panic!("fixture passkey url"),
    }
}

pub fn run(mut state: AuthState, event: AuthEvent) -> (AuthState, Vec<AuthEffect>) {
    let fx = ente_feature_auth::step(&mut state, event);
    (state, fx)
}

pub fn has(fx: &[AuthEffect], want: &AuthEffect) -> bool {
    fx.contains(want)
}

pub fn has_send(fx: &[AuthEffect]) -> bool {
    fx.iter().any(|e| {
        matches!(
            e,
            AuthEffect::SendLoginStart { .. }
                | AuthEffect::SendPassword { .. }
                | AuthEffect::SendCode { .. }
                | AuthEffect::SendResend { .. }
                | AuthEffect::SendPollPasskey { .. }
                | AuthEffect::SendPasskeyDeepLink { .. }
                | AuthEffect::SendStartAccountRecovery { .. }
                | AuthEffect::SendStartTwoFactorRecovery { .. }
                | AuthEffect::SendRecovery { .. }
                | AuthEffect::SendLogout
        )
    })
}

pub fn totp_opts() -> SecondFactorOptions {
    SecondFactorOptions {
        email: "user@example.com".into(),
        purpose: FlowPurpose::Login,
        factors: SecondFactorMethods::TotpOnly,
    }
}

pub fn both_opts() -> SecondFactorOptions {
    SecondFactorOptions {
        email: "user@example.com".into(),
        purpose: FlowPurpose::Login,
        factors: SecondFactorMethods::Both {
            passkey_url: fixture_passkey("https://accounts.ente.io/passkeys/verify?s=x"),
        },
    }
}

pub fn passkey_only_opts() -> SecondFactorOptions {
    SecondFactorOptions {
        email: "user@example.com".into(),
        purpose: FlowPurpose::Login,
        factors: SecondFactorMethods::PasskeyOnly {
            url: fixture_passkey("https://accounts.ente.io/passkeys/verify?s=y"),
        },
    }
}

pub fn email_snapshot() -> FormSnapshot {
    FormSnapshot::Email(EmailField::unchecked("user@example.com".into()))
}

pub fn signed_in_session() -> SignedInSession {
    SignedInSession {
        user_id: 7,
        resumed: false,
        storage: None,
    }
}

pub fn signed_in_session_with_storage() -> SignedInSession {
    SignedInSession {
        user_id: 7,
        resumed: true,
        storage: Some(ente_sync::CredentialStorage::Keyring),
    }
}
