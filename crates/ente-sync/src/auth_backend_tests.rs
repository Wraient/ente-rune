#[test]
fn unavailable_browser_url_preserves_successful_second_factor_challenge() {
    assert_eq!(
        super::second_factor(true, true, || Err(ente_accounts::Error::MissingField("accountsUrl"))),
        crate::auth::AuthState::SecondFactor {
            totp: true,
            passkey_url: None
        }
    );
}

#[test]
fn invalid_browser_scheme_is_not_exposed_as_a_passkey_target() {
    for value in [
        "javascript:fixture",
        "file:///tmp/fixture",
        "//accounts.ente.io/path",
        "https://",
    ] {
        assert_eq!(
            super::second_factor(true, true, || Ok(value.into())),
            crate::auth::AuthState::SecondFactor {
                totp: true,
                passkey_url: None
            }
        );
    }
}
#[test]
fn passkey_debug_is_redacted_and_browser_handoff_keeps_the_url() {
    let value = "https://accounts.ente.io/passkeys/verify?passkeySessionID=fixture-secret";
    let url = crate::auth::PasskeyUrl::parse(value.into()).unwrap();
    assert_eq!(&*url, value);
    assert_eq!(url, url.clone());
    let event = crate::Event::AuthResult {
        ticket: crate::AuthTicket {
            generation: 1,
            attempt: 1,
        },
        outcome: crate::AuthOutcome::Challenge(crate::auth::AuthState::SecondFactor {
            totp: false,
            passkey_url: Some(url),
        }),
    };
    let debug = format!("{event:?}");
    assert!(!debug.contains("fixture-secret"));
    assert!(!debug.contains("passkeySessionID"));
}

#[test]
fn backend_failure_labels_never_echo_input_or_urls() {
    let serde: serde_json::Error = serde_json::from_str::<u8>("\"sentinel@example.com\"").unwrap_err();
    for error in [
        ente_accounts::Error::Serialization(serde),
        ente_accounts::Error::Decode("sentinel@example.com".into()),
        ente_accounts::Error::Http(ente_core::http::Error::Http {
            status: 400,
            path: "/users/srp/attributes?email=sentinel@example.com".into(),
        }),
    ] {
        let failure = crate::AuthFailureKind::from(error);
        for text in [format!("{failure:?}"), failure.to_string()] {
            assert!(!text.contains("sentinel"), "raw backend text leaked: {text}");
        }
    }
}

#[tokio::test]
async fn a_closed_loopback_port_is_a_network_failure() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    // Keep the port owned by this test; accept once and close at the transport layer so
    // another process can never take the port and answer with HTTP.
    std::thread::Builder::new()
        .name("closed-port".into())
        .spawn(move || {
            let _ = listener.accept();
        })
        .unwrap();
    let client = ente_accounts::AccountsClient::new(
        ente_accounts::AccountsClientConfig::new("io.ente.rune").with_origin(format!("http://{address}")),
    )
    .unwrap();
    let error = super::execute(
        &client,
        crate::auth_execution::FlowState::Empty,
        crate::AuthCommand::LoginStart {
            email: "sentinel@example.com".into(),
        },
    )
    .await;
    let Err(error) = error else {
        panic!("a closed port must fail the login");
    };
    let kind = *error
        .downcast_ref::<crate::AuthFailureKind>()
        .expect("typed backend failure");
    assert_eq!(kind, crate::AuthFailureKind::Network);
    assert!(!kind.to_string().contains("sentinel"));
    assert!(!format!("{kind:?}").contains("sentinel"));
}

#[test]
fn every_typed_accounts_error_keeps_its_kind() {
    for (error, kind) in [
        (
            ente_accounts::Error::IncorrectPassword,
            crate::AuthFailureKind::IncorrectPassword,
        ),
        (
            ente_accounts::Error::IncorrectEmailVerificationCode,
            crate::AuthFailureKind::IncorrectEmailCode,
        ),
        (
            ente_accounts::Error::EmailVerificationCodeExpired,
            crate::AuthFailureKind::EmailCodeExpired,
        ),
        (
            ente_accounts::Error::EmailVerificationRateLimited,
            crate::AuthFailureKind::EmailRateLimited,
        ),
        (
            ente_accounts::Error::IncorrectTotp,
            crate::AuthFailureKind::IncorrectTotp,
        ),
        (
            ente_accounts::Error::IncorrectRecoveryKey,
            crate::AuthFailureKind::IncorrectRecoveryKey,
        ),
        (
            ente_accounts::Error::MalformedRecoveryKey,
            crate::AuthFailureKind::IncorrectRecoveryKey,
        ),
        (
            ente_accounts::Error::TotpRateLimited,
            crate::AuthFailureKind::TotpRateLimited,
        ),
        (
            ente_accounts::Error::SrpSessionExpired,
            crate::AuthFailureKind::SessionExpired,
        ),
        (
            ente_accounts::Error::SecondFactorSessionExpired,
            crate::AuthFailureKind::SessionExpired,
        ),
        (
            ente_accounts::Error::SessionInvalid,
            crate::AuthFailureKind::SessionExpired,
        ),
        (
            ente_accounts::Error::NotRegistered,
            crate::AuthFailureKind::NotRegistered,
        ),
        (
            ente_accounts::Error::SignupIncomplete,
            crate::AuthFailureKind::SignupIncomplete,
        ),
        (
            ente_accounts::Error::Decode("fixture".into()),
            crate::AuthFailureKind::Other,
        ),
    ] {
        assert_eq!(crate::AuthFailureKind::from(error), kind);
    }
}

#[test]
fn two_factor_session_ids_redact_in_debug() {
    let response: ente_accounts::models::AuthResponse = serde_json::from_value(serde_json::json!({
        "id": 7,
        "twoFactorSessionID": "fixture-2fa-session-sentinel",
    }))
    .expect("fixture two-factor response");
    assert_eq!(
        response.get_two_factor_session_id().map(String::as_str),
        Some("fixture-2fa-session-sentinel")
    );
    let debug = format!("{response:?}");
    assert!(!debug.contains("fixture-2fa-session-sentinel"), "{debug}");
    assert!(debug.contains("[REDACTED]"), "{debug}");
}
