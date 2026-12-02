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
