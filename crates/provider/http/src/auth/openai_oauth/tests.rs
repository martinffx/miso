use super::*;
use jsonwebtoken::{EncodingKey, Header, encode};
use serde::Serialize;
use std::io::{Read, Write};
use std::net::TcpStream;

const TEST_JWT_PRIVATE_KEY: &str = "-----BEGIN PRIVATE KEY-----\nMIIEvAIBADANBgkqhkiG9w0BAQEFAASCBKYwggSiAgEAAoIBAQDtWNxHWyjbIQNK\ngXYqMdRtdZ2VWxlNKIEyuwQFocUJnhIblMrnmlHggc6my9olY8/3ilnH9kzaYttu\nX9NaPwDNAuti0CCViqkyIQe05Y6kp5k1JIe51bj2bWJo6LvwDsoL0IHUmZVPh1eU\n0w82CjPx6wkbFaTPVgIyLT99k9HMtFAEuHvDr0I+vIfadetcEIJnfYrWx7utBN9C\nZKu1Wm6VJyUSVbPvAN8n8wmXKpPmdZQOJ2aE/goU3Jv7sHRC3pMCN2Hhk6Ts1jEm\nhWzgaCVIyVBQSvqLK9So/j5O9q9XCcL4DpVPZnGPaalStAKkqjInIRpSriaa5WDj\nh3r+/CNVAgMBAAECggEAI/r3kb2pCOcNR6sujaD2Mg3FcNHZmQ/N3jHpnyzx4M5c\nsl+xDsEfLmifOjvm+woRidYoXB7jcavQ1f+i26h3Z5zMsDMa7XCSy62kLHEsWZuq\npxq9lJdorbrRU1QMwYyMZpQaSm9p6h97UG1affe3/jGCNN/oFyJTvOWNHW1ePajB\nQm0Arcv/Gdqk4LnvuwEmDWgQdaKmprSl2AHCT87uo5SF+Cgtml+ExA68QuvZsKw6\nynkQaAet/IfgYXUdMP/ZVwzZFfXylf3ZKySQCxZMOqPGDE3v6dQrlN09dMvmqaE7\npPPZKju0SEYPOGvgPgYViHx/OzjtCBcuPMcNtdAldQKBgQD8pPE74SFNGhJVqHOz\nGwF7G2NWJTq8hOGGTSSCK4F/dPeiJpWnVq2huShu1hNObkQ+rV8HCOKdEpWuu+GD\ndCOJ1UublN6oOHMcjRcDdmUmu/TESPSJLAUgQbrOe1CyfL6CSPa1WbhVv3P3SLOH\n7wwtEK5qx4gfMVlP+DrSv1BeNwKBgQDwf+dTzvQuCqwIUEpOLwzjaiTttjzToFXw\n0JFmIQTbKyHxjIkX5IrRHf9Xo4hf+IRRkndWXFVm+VBBwgzedUplvCHBBbDgQkcD\n+sMUNcWvcg7KIFUfg6/1IWL3zQRWH5XeRexm7X1Krxjuwrn893h2WMxqVty9WynU\n/CtuLBdk0wKBgBbDgdzkVwzMaZSAPhSIPWTrPdMYPaeYzX09XCnCY8OpNVrN4TQX\nskNdHJCIB2tMsid3lZVbrpd6gjQhR5uBjmYv6sUU7872byDGcallNI3953r8G9R0\nO+4BHiTWpZm/dabljh0e/WX0fy1rxolb95vj4eNLIS+2UZbMBfjRNhuXAoGAQZDt\nNRkH0wGP0xhomZYUMm++r5vuS1e79lI2QZyg4UuKDntc6Mmi2s4NzgvEYz2yfTas\nGDxGADPaIINR1NgvNzsqDKCLjygiikA0LO9X/LPgulREQLo7H15ByAL5uq0Tw6xW\nfd0jOlgwOO+XmxKwobslx5v0xB71cZ5qDLgyjIcCgYARXKwm7/mGApQBfXRoLfT0\n7H1EbMxD33V+IxDCzQfOkrAOyTjzMGnmgHrHnJCWadcwHtty/sYZ/gxXD6lS+dTO\ncV/PA8/AvcRJNC6vjBPyYupF9wBn47IwSh9oMjuyLpZaUzqxV1kbfOdtTpSBp5AL\nfs+DSx0yAUJ/Dt1cV+hEhA==\n-----END PRIVATE KEY-----\n";
const TEST_JWT_MODULUS: &str = "7VjcR1so2yEDSoF2KjHUbXWdlVsZTSiBMrsEBaHFCZ4SG5TK55pR4IHOpsvaJWPP94pZx_ZM2mLbbl_TWj8AzQLrYtAglYqpMiEHtOWOpKeZNSSHudW49m1iaOi78A7KC9CB1JmVT4dXlNMPNgoz8esJGxWkz1YCMi0_fZPRzLRQBLh7w69CPryH2nXrXBCCZ32K1se7rQTfQmSrtVpulSclElWz7wDfJ_MJlyqT5nWUDidmhP4KFNyb-7B0Qt6TAjdh4ZOk7NYxJoVs4GglSMlQUEr6iyvUqP4-TvavVwnC-A6VT2Zxj2mpUrQCpKoyJyEaUq4mmuVg44d6_vwjVQ";
const TEST_JWT_EXPONENT: &str = "AQAB";
const TEST_JWT_KID: &str = "test-kid";

#[derive(Serialize)]
struct TestJwtClaims {
    iss: String,
    aud: String,
    exp: u64,
    chatgpt_account_id: String,
}

fn secret(value: &str) -> SecretValue {
    SecretValue::from(value)
}

fn test_pkce() -> PkceCodes {
    PkceCodes {
        verifier: "verifier-1234567890verifier-1234567890verifier".to_string(),
        challenge: "challenge-123".to_string(),
    }
}

fn test_token(payload: &str) -> String {
    let header = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(r#"{"alg":"none"}"#);
    let body = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(payload);
    format!("{header}.{body}.sig")
}

fn test_jwks() -> JwkSet {
    serde_json::from_value(serde_json::json!({
        "keys": [
            {
                "kty": "RSA",
                "use": "sig",
                "kid": TEST_JWT_KID,
                "alg": "RS256",
                "n": TEST_JWT_MODULUS,
                "e": TEST_JWT_EXPONENT
            }
        ]
    }))
    .unwrap()
}

fn signed_test_token_with_issuer(account_id: &str, issuer: &str) -> String {
    let mut header = Header::new(Algorithm::RS256);
    header.kid = Some(TEST_JWT_KID.to_string());
    encode(
        &header,
        &TestJwtClaims {
            iss: issuer.to_string(),
            aud: CLIENT_ID.to_string(),
            exp: 4_102_444_800,
            chatgpt_account_id: account_id.to_string(),
        },
        &EncodingKey::from_rsa_pem(TEST_JWT_PRIVATE_KEY.as_bytes()).unwrap(),
    )
    .unwrap()
}

fn signed_test_token(account_id: &str) -> String {
    signed_test_token_with_issuer(account_id, "https://auth0.openai.com/")
}

#[test]
fn authorize_url_includes_required_oauth_params() {
    let url = build_authorize_url(
        "http://localhost:1455/auth/callback",
        &test_pkce(),
        "state-123",
    );

    assert!(url.contains("response_type=code"));
    assert!(url.contains("client_id=app_EMoamEEZ73f0CkXaXp7hrann"));
    assert!(url.contains("code_challenge=challenge-123"));
    assert!(url.contains("code_challenge_method=S256"));
    assert!(url.contains("state=state-123"));
    assert!(url.contains("offline_access"));
}

#[test]
fn callback_parsing_returns_authorization_code() {
    let code = parse_callback_url(
        "http://localhost:1455/auth/callback?code=auth-code&state=expected-state",
        "expected-state",
    )
    .unwrap();

    assert_eq!(code, "auth-code");
}

#[test]
fn callback_parsing_surfaces_clear_error_for_failed_callback() {
    let err = parse_callback_url(
        "http://localhost:1455/auth/callback?error=access_denied&error_description=Nope&state=expected-state",
        "expected-state",
    )
    .unwrap_err();

    assert!(err.to_string().contains("Nope"));
}

#[test]
fn extract_account_id_uses_id_token_then_access_token_fallback() {
    let id_token = test_token(r#"{"chatgpt_account_id":"from-id"}"#);
    let access_token =
        test_token(r#"{"https://api.openai.com/auth":{"chatgpt_account_id":"from-access"}}"#);
    let tokens = TokenResponse {
        id_token,
        access_token,
        refresh_token: "refresh".to_string(),
        expires_in: Some(3600),
    };

    assert_eq!(extract_account_id(&tokens), Some("from-id".to_string()));
}

#[test]
fn callback_parsing_for_redirect_rejects_unexpected_path() {
    let err = parse_callback_url_for_redirect(
        "http://localhost:1455/not-callback?code=auth-code&state=expected-state",
        Some("http://localhost:1455/auth/callback"),
        "expected-state",
    )
    .unwrap_err();

    assert!(err.to_string().contains("unexpected OAuth callback path"));
}

#[test]
fn openai_jwt_validation_accepts_signed_token_with_expected_claims() {
    let claims = validate_openai_jwt(&signed_test_token("acct-123"), &test_jwks()).unwrap();

    assert_eq!(
        extract_account_id_from_claims(claims),
        Some("acct-123".to_string())
    );
}

#[test]
fn openai_jwt_validation_accepts_signed_token_with_current_issuer() {
    let claims = validate_openai_jwt(
        &signed_test_token_with_issuer("acct-123", "https://auth.openai.com"),
        &test_jwks(),
    )
    .unwrap();

    assert_eq!(
        extract_account_id_from_claims(claims),
        Some("acct-123".to_string())
    );
}

#[test]
fn summarize_jwt_claims_reports_safe_validation_metadata() {
    let token = test_token(&format!(
        r#"{{"iss":"https://auth.openai.com/","aud":["other","{}"],"exp":123,"chatgpt_account_id":"acct-1","https://api.openai.com/auth":{{"chatgpt_account_id":"acct-2"}}}}"#,
        CLIENT_ID
    ));

    let summary = summarize_jwt_claims(&token);

    assert_eq!(
        summary,
        JwtDebugSummary {
            parseable_claims: true,
            issuer: Some("https://auth.openai.com/".to_string()),
            audience_matches_client: Some(true),
            exp: Some(123),
            has_top_level_chatgpt_account_id: true,
            has_nested_chatgpt_account_id: true,
        }
    );
}

#[test]
fn complete_authorization_stores_successful_oauth_record() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("auth.json");
    let id_token = test_token(r#"{"chatgpt_account_id":"acct-123"}"#);
    let state = std::sync::Arc::new(std::sync::Mutex::new(String::new()));

    complete_authorization(
        &path,
        {
            let state = state.clone();
            move |auth_url| {
                let url = Url::parse(auth_url).unwrap();
                let value = url
                    .query_pairs()
                    .find(|(key, _)| key == "state")
                    .map(|(_, value)| value.into_owned())
                    .unwrap();
                *state.lock().unwrap() = value;
                Ok(())
            }
        },
        {
            let state = state.clone();
            move |_expected_state| {
                Ok(format!(
                    "http://localhost:1455/auth/callback?code=auth-code&state={}",
                    state.lock().unwrap().clone()
                ))
            }
        },
        move |code, redirect_uri, _pkce| {
            assert_eq!(code, "auth-code");
            assert_eq!(redirect_uri, "http://localhost:1455/auth/callback");
            Ok(TokenResponse {
                id_token: id_token.clone(),
                access_token: "access-token".to_string(),
                refresh_token: "refresh-token".to_string(),
                expires_in: Some(3600),
            })
        },
        || Ok(1_000),
    )
    .unwrap();

    let store = crate::auth::AuthStore::load_from(&path).unwrap();
    assert_eq!(
        store.get(crate::auth::OPENAI_OAUTH_PROVIDER),
        Some(&crate::auth::AuthRecord::OAuth {
            access: secret("access-token"),
            refresh: secret("refresh-token"),
            expires: 3_601_000,
            account_id: Some("acct-123".to_string()),
        })
    );
}

#[test]
fn complete_authorization_surfaces_clear_auth_error_for_malformed_token_exchange() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("auth.json");
    let state = std::sync::Arc::new(std::sync::Mutex::new(String::new()));

    let err = complete_authorization(
        &path,
        {
            let state = state.clone();
            move |auth_url| {
                let url = Url::parse(auth_url).unwrap();
                let value = url
                    .query_pairs()
                    .find(|(key, _)| key == "state")
                    .map(|(_, value)| value.into_owned())
                    .unwrap();
                *state.lock().unwrap() = value;
                Ok(())
            }
        },
        {
            let state = state.clone();
            move |_expected_state| {
                Ok(format!(
                    "http://localhost:1455/auth/callback?code=auth-code&state={}",
                    state.lock().unwrap().clone()
                ))
            }
        },
        |_code, _redirect_uri, _pkce| {
            Ok(TokenResponse {
                id_token: "not-a-jwt".to_string(),
                access_token: "access-token".to_string(),
                refresh_token: "refresh-token".to_string(),
                expires_in: Some(3600),
            })
        },
        || Ok(1_000),
    )
    .unwrap_err();

    assert!(err.to_string().contains("invalid"));
}

#[test]
fn refresh_window_includes_tokens_expiring_within_five_minutes() {
    assert!(should_refresh(1_000, 1_000));
    assert!(should_refresh(301_000, 1_000));
    assert!(!should_refresh(301_001, 1_000));
}

#[test]
fn extract_account_id_does_not_fall_back_to_organizations() {
    let tokens = TokenResponse {
        id_token: test_token(r#"{"organizations":[{"id":"org_123"}]}"#),
        access_token: test_token(r#"{}"#),
        refresh_token: "refresh".to_string(),
        expires_in: Some(3600),
    };

    assert_eq!(extract_account_id(&tokens), None);
}

#[test]
fn complete_authorization_requires_explicit_chatgpt_account_id() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("auth.json");
    let state = std::sync::Arc::new(std::sync::Mutex::new(String::new()));

    let err = complete_authorization(
        &path,
        {
            let state = state.clone();
            move |auth_url| {
                let url = Url::parse(auth_url).unwrap();
                let value = url
                    .query_pairs()
                    .find(|(key, _)| key == "state")
                    .map(|(_, value)| value.into_owned())
                    .unwrap();
                *state.lock().unwrap() = value;
                Ok(())
            }
        },
        {
            let state = state.clone();
            move |_expected_state| {
                Ok(format!(
                    "http://localhost:1455/auth/callback?code=auth-code&state={}",
                    state.lock().unwrap().clone()
                ))
            }
        },
        |_code, _redirect_uri, _pkce| {
            Ok(TokenResponse {
                id_token: test_token(r#"{"sub":"user-1"}"#),
                access_token: test_token(r#"{"sub":"user-1"}"#),
                refresh_token: "refresh-token".to_string(),
                expires_in: Some(3600),
            })
        },
        || Ok(1_000),
    )
    .unwrap_err();

    assert_eq!(
        err.to_string(),
        "OpenAI OAuth credentials missing chatgpt_account_id; run 'miso auth openai'"
    );
}

#[test]
fn html_error_escapes_callback_error_text() {
    let page = html_error("<script>alert('xss')</script>");

    assert!(page.contains("&lt;script&gt;alert(&#39;xss&#39;)&lt;/script&gt;"));
    assert!(!page.contains("<script>"));
}

#[tokio::test]
async fn refresh_oauth_record_updates_expiring_tokens() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("auth.json");
    store_openai_oauth_record(
        &path,
        "old-access".to_string(),
        "old-refresh".to_string(),
        1_000,
        Some("acct-1".to_string()),
    )
    .unwrap();

    let refreshed = refresh_oauth_record_if_needed(
        &path,
        OAuthCredentials {
            access: secret("old-access"),
            refresh: secret("old-refresh"),
            expires: 1_000,
            account_id: "acct-1".to_string(),
        },
        1_000,
        |_refresh| async {
            Ok(RefreshTokenResponse {
                id_token: Some(test_token(r#"{"chatgpt_account_id":"acct-2"}"#)),
                access_token: "new-access".to_string(),
                refresh_token: Some("new-refresh".to_string()),
                expires_in: Some(3600),
            })
        },
    )
    .await
    .unwrap();

    assert_eq!(
        refreshed,
        OAuthCredentials {
            access: secret("new-access"),
            refresh: secret("new-refresh"),
            expires: 3_601_000,
            account_id: "acct-1".to_string(),
        }
    );
}

#[tokio::test]
async fn refresh_oauth_record_fails_after_logout_without_writing_the_login_back() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("auth.json");

    let err = refresh_oauth_record(
        &path,
        secret("old-refresh"),
        "acct-1".to_string(),
        1_000,
        |_refresh| async { panic!("must not call the token endpoint") },
    )
    .await
    .unwrap_err();

    assert!(matches!(err, AuthError::MissingCredentials(_)));
    assert!(!path.exists());
}

#[test]
fn callback_listener_ignores_invalid_requests_until_valid_callback_arrives() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let state = "expected-state".to_string();

    let sender = std::thread::spawn({
        let state = state.clone();
        move || {
            let mut invalid = TcpStream::connect(("127.0.0.1", port)).unwrap();
            std::thread::sleep(Duration::from_millis(100));
            invalid
                .write_all(
                    b"POST /auth/callback?code=bad&state=wrong HTTP/1.1\r\nHost: localhost\r\n\r\n",
                )
                .unwrap();
            let mut response = String::new();
            invalid.read_to_string(&mut response).unwrap();
            assert!(response.contains("Bad Request"));

            let mut wrong_path = TcpStream::connect(("127.0.0.1", port)).unwrap();
            wrong_path
                .write_all(
                    b"GET /wrong-path?code=bad&state=expected-state HTTP/1.1\r\nHost: localhost\r\n\r\n",
                )
                .unwrap();
            let mut response = String::new();
            wrong_path.read_to_string(&mut response).unwrap();
            assert!(response.contains("Authorization Failed"));

            let mut valid = TcpStream::connect(("127.0.0.1", port)).unwrap();
            let request = format!(
                "GET /auth/callback?code=good&state={state} HTTP/1.1\r\nHost: localhost\r\n\r\n"
            );
            valid.write_all(request.as_bytes()).unwrap();
            let mut response = String::new();
            valid.read_to_string(&mut response).unwrap();
            assert!(response.contains("Authorization Successful"));
        }
    });

    let callback = wait_for_callback(
        listener,
        &state,
        "/auth/callback",
        Duration::from_secs(CALLBACK_TIMEOUT_SECS),
    )
    .unwrap();
    sender.join().unwrap();

    assert_eq!(
        callback,
        format!("http://localhost:{port}/auth/callback?code=good&state={state}")
    );
}

/// Closes `stream` with a reset instead of an orderly end.
fn reset(stream: TcpStream) {
    use std::os::fd::AsRawFd;
    let linger = libc::linger {
        l_onoff: 1,
        l_linger: 0,
    };
    // SAFETY: the descriptor is open and `linger` is the type SO_LINGER reads.
    let set = unsafe {
        libc::setsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_LINGER,
            (&raw const linger).cast(),
            size_of::<libc::linger>() as libc::socklen_t,
        )
    };
    assert_eq!(set, 0);
}

#[test]
fn callback_listener_outlasts_an_empty_a_reset_and_a_silent_socket() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let connect = || TcpStream::connect(("127.0.0.1", port)).unwrap();
    // Spare connections: one is closed unused, one is reset, one stays open and says nothing.
    drop(connect());
    reset(connect());
    let _silent = connect();
    let mut valid = connect();
    valid
        .write_all(b"GET /auth/callback?code=good&state=expected HTTP/1.1\r\n\r\n")
        .unwrap();

    let callback = wait_for_callback(
        listener,
        "expected",
        "/auth/callback",
        Duration::from_secs(20),
    )
    .unwrap();

    assert!(callback.contains("code=good"));
}

#[test]
fn callback_listener_times_out_while_connections_keep_arriving() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    // Enough waiting requests that the listener never finds its queue empty.
    let _waiting: Vec<_> = (0..20)
        .map(|_| {
            let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
            stream.write_all(b"POST / HTTP/1.1\r\n\r\n").unwrap();
            stream
        })
        .collect();
    let mut valid = TcpStream::connect(("127.0.0.1", port)).unwrap();
    valid
        .write_all(b"GET /auth/callback?code=late&state=expected HTTP/1.1\r\n\r\n")
        .unwrap();

    let err =
        wait_for_callback(listener, "expected", "/auth/callback", Duration::ZERO).unwrap_err();

    assert!(err.to_string().contains("timed out"), "{err}");
}

fn store_login(path: &Path, access: &str, refresh: &str) {
    store_openai_oauth_record(
        path,
        access.to_string(),
        refresh.to_string(),
        1_000,
        Some("acct-1".to_string()),
    )
    .unwrap();
}

fn refreshed_tokens(access: &str, refresh: Option<&str>) -> RefreshTokenResponse {
    RefreshTokenResponse {
        id_token: None,
        access_token: access.to_string(),
        refresh_token: refresh.map(str::to_string),
        expires_in: Some(3600),
    }
}

#[tokio::test]
async fn a_logout_during_a_refresh_is_not_undone() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("auth.json");
    store_login(&path, "old-access", "old-refresh");

    let err = refresh_oauth_record(
        &path,
        secret("old-refresh"),
        "acct-1".to_string(),
        1_000,
        |_refresh| async {
            let openai = miso_core::config::ProviderId::new("openai").unwrap();
            crate::auth::remove_auth_records(&path, &openai).unwrap();
            Ok(refreshed_tokens("new-access", None))
        },
    )
    .await
    .unwrap_err();

    assert!(matches!(err, AuthError::MissingCredentials(_)), "{err}");
    let store = load_auth_store(&path).unwrap();
    assert!(store.get(OPENAI_OAUTH_PROVIDER).is_none());
}

#[tokio::test]
async fn a_new_login_to_the_same_account_during_a_refresh_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("auth.json");
    store_login(&path, "old-access", "old-refresh");

    let err = refresh_oauth_record(
        &path,
        secret("old-refresh"),
        "acct-1".to_string(),
        1_000,
        |_refresh| async {
            store_login(&path, "other-access", "other-refresh");
            Ok(refreshed_tokens("new-access", None))
        },
    )
    .await
    .unwrap_err();

    assert!(err.to_string().contains("/restart"), "{err}");
    let store = load_auth_store(&path).unwrap();
    assert!(matches!(
        store.get(OPENAI_OAUTH_PROVIDER),
        Some(crate::auth::AuthRecord::OAuth { access, .. }) if access.expose_secret() == "other-access"
    ));
}

#[tokio::test]
async fn a_refresh_that_returns_a_blank_access_token_keeps_the_stored_login() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("auth.json");
    store_login(&path, "old-access", "old-refresh");

    let err = refresh_oauth_record(
        &path,
        secret("old-refresh"),
        "acct-1".to_string(),
        1_000,
        |_refresh| async { Ok(refreshed_tokens("  ", None)) },
    )
    .await
    .unwrap_err();

    assert!(matches!(err, AuthError::OAuth(_)), "{err}");
    let store = load_auth_store(&path).unwrap();
    assert!(matches!(
        store.get(OPENAI_OAUTH_PROVIDER),
        Some(crate::auth::AuthRecord::OAuth { access, .. }) if access.expose_secret() == "old-access"
    ));
}

#[tokio::test]
async fn a_refresh_that_returns_a_blank_refresh_token_keeps_the_one_it_used() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("auth.json");
    store_login(&path, "old-access", "old-refresh");

    let refreshed = refresh_oauth_record(
        &path,
        secret("old-refresh"),
        "acct-1".to_string(),
        1_000,
        |_refresh| async { Ok(refreshed_tokens("new-access", Some(""))) },
    )
    .await
    .unwrap();

    assert_eq!(refreshed.refresh, secret("old-refresh"));
}

#[test]
fn validated_token_response_rejects_expiry_overflow() {
    let err = validated_token_response(
        TokenResponse {
            id_token: test_token(r#"{"chatgpt_account_id":"acct-123"}"#),
            access_token: "access-token".to_string(),
            refresh_token: "refresh-token".to_string(),
            expires_in: Some(u64::MAX),
        },
        1,
        None,
    )
    .unwrap_err();

    assert!(err.to_string().contains("expires_in overflow"));
}

#[test]
fn debug_output_redacts_oauth_secrets() {
    let pkce = format!(
        "{:?}",
        PkceCodes {
            verifier: "pkce-verifier-secret".into(),
            challenge: "pkce-challenge".into(),
        }
    );
    assert!(pkce.contains("PkceCodes"));
    assert!(!pkce.contains("pkce-verifier-secret"));

    let token = format!(
        "{:?}",
        TokenResponse {
            id_token: "id-secret".into(),
            access_token: "access-secret".into(),
            refresh_token: "refresh-secret".into(),
            expires_in: Some(3600),
        }
    );
    assert!(token.contains("TokenResponse") && token.contains("3600"));
    for secret in ["id-secret", "access-secret", "refresh-secret"] {
        assert!(!token.contains(secret), "{token}");
    }

    let refresh = format!(
        "{:?}",
        RefreshTokenResponse {
            id_token: Some("id-secret".into()),
            access_token: "access-secret".into(),
            refresh_token: Some("refresh-secret".into()),
            expires_in: None,
        }
    );
    assert!(refresh.contains("RefreshTokenResponse"));
    for secret in ["id-secret", "access-secret", "refresh-secret"] {
        assert!(!refresh.contains(secret), "{refresh}");
    }
}
