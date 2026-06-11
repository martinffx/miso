use crate::auth::{AuthError, SecretValue, store_openai_oauth_record};
use base64::Engine;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::future::Future;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::Command;
use std::thread;
use std::time::Duration;
use url::Url;

pub const CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
pub const ISSUER: &str = "https://auth.openai.com";
pub const DEFAULT_PORT: u16 = 1455;
pub const FALLBACK_PORT: u16 = 1457;
pub const CALLBACK_TIMEOUT_SECS: u64 = 300;
pub const TOKEN_EXCHANGE_TIMEOUT_SECS: u64 = 30;
pub const REFRESH_WINDOW_MS: u64 = 5 * 60 * 1000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PkceCodes {
    pub verifier: String,
    pub challenge: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct TokenResponse {
    pub id_token: String,
    pub access_token: String,
    pub refresh_token: String,
    pub expires_in: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct RefreshTokenResponse {
    pub id_token: Option<String>,
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_in: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefreshedOAuthRecord {
    pub access: SecretValue,
    pub refresh: SecretValue,
    pub expires: u64,
    pub account_id: String,
}

fn required_account_id(account_id: Option<String>) -> Result<String, AuthError> {
    account_id.ok_or_else(|| {
        AuthError::MissingCredentials(
            "OpenAI OAuth credentials missing chatgpt_account_id; run 'miso auth openai'"
                .to_string(),
        )
    })
}

fn validated_token_response(
    tokens: TokenResponse,
    now_ms: u64,
) -> Result<(TokenResponse, String, u64), AuthError> {
    if parse_jwt_claims(&tokens.id_token).is_none()
        && parse_jwt_claims(&tokens.access_token).is_none()
    {
        return Err(AuthError::OAuth(
            "invalid OpenAI OAuth token response".to_string(),
        ));
    }
    let account_id = required_account_id(extract_account_id(&tokens))?;
    let expires = now_ms + tokens.expires_in.unwrap_or(3600) * 1000;
    Ok((tokens, account_id, expires))
}

fn finalize_authorization<P: AsRef<Path>>(
    auth_path: P,
    tokens: TokenResponse,
    account_id: String,
    expires: u64,
) -> Result<(), AuthError> {
    store_openai_oauth_record(
        auth_path,
        tokens.access_token,
        tokens.refresh_token,
        expires,
        Some(account_id),
    )
}

fn run_authorization<P, L, A, E, N>(
    auth_path: P,
    redirect_uri: &str,
    launch_browser: L,
    await_callback: A,
    exchange_code: E,
    now_ms: N,
) -> Result<(), AuthError>
where
    P: AsRef<std::path::Path>,
    L: FnOnce(&str) -> Result<(), AuthError>,
    A: FnOnce(&str) -> Result<String, AuthError>,
    E: FnOnce(&str, &str, &PkceCodes) -> Result<TokenResponse, AuthError>,
    N: FnOnce() -> Result<u64, AuthError>,
{
    let pkce = generate_pkce();
    let state = generate_state();
    let auth_url = build_authorize_url(redirect_uri, &pkce, &state);

    launch_browser(&auth_url)?;
    let callback_url = await_callback(&state)?;
    let code = parse_callback_url(&callback_url, &state)?;
    let tokens = exchange_code(&code, redirect_uri, &pkce)?;
    let (tokens, account_id, expires) = validated_token_response(tokens, now_ms()?)?;
    finalize_authorization(auth_path, tokens, account_id, expires)
}

pub fn build_authorize_url(redirect_uri: &str, pkce: &PkceCodes, state: &str) -> String {
    let mut params = url::form_urlencoded::Serializer::new(String::new());
    params.append_pair("response_type", "code");
    params.append_pair("client_id", CLIENT_ID);
    params.append_pair("redirect_uri", redirect_uri);
    params.append_pair("scope", "openid profile email offline_access");
    params.append_pair("code_challenge", &pkce.challenge);
    params.append_pair("code_challenge_method", "S256");
    params.append_pair("id_token_add_organizations", "true");
    params.append_pair("codex_cli_simplified_flow", "true");
    params.append_pair("state", state);
    params.append_pair("originator", "miso");
    format!("{ISSUER}/oauth/authorize?{}", params.finish())
}

pub fn extract_account_id(tokens: &TokenResponse) -> Option<String> {
    parse_jwt_claims(&tokens.id_token)
        .and_then(extract_account_id_from_claims)
        .or_else(|| parse_jwt_claims(&tokens.access_token).and_then(extract_account_id_from_claims))
}

pub fn parse_callback_url(callback_url: &str, expected_state: &str) -> Result<String, AuthError> {
    let url = Url::parse(callback_url)
        .map_err(|err| AuthError::OAuth(format!("invalid OpenAI OAuth callback URL: {err}")))?;

    let state = url
        .query_pairs()
        .find(|(key, _)| key == "state")
        .map(|(_, value)| value.into_owned())
        .ok_or_else(|| AuthError::OAuth("missing OAuth state in callback".to_string()))?;

    if state != expected_state {
        return Err(AuthError::OAuth(
            "invalid OAuth state in callback".to_string(),
        ));
    }

    if let Some(error) = url
        .query_pairs()
        .find(|(key, _)| key == "error")
        .map(|(_, value)| value.into_owned())
    {
        let description = url
            .query_pairs()
            .find(|(key, _)| key == "error_description")
            .map(|(_, value)| value.into_owned())
            .unwrap_or(error);
        return Err(AuthError::OAuth(format!(
            "OpenAI OAuth callback failed: {description}"
        )));
    }

    url.query_pairs()
        .find(|(key, _)| key == "code")
        .map(|(_, value)| value.into_owned())
        .filter(|code| !code.is_empty())
        .ok_or_else(|| AuthError::OAuth("missing authorization code in callback".to_string()))
}

pub fn complete_authorization<P, L, A, E, N>(
    auth_path: P,
    launch_browser: L,
    await_callback: A,
    exchange_code: E,
    now_ms: N,
) -> Result<(), AuthError>
where
    P: AsRef<std::path::Path>,
    L: FnOnce(&str) -> Result<(), AuthError>,
    A: FnOnce(&str) -> Result<String, AuthError>,
    E: FnOnce(&str, &str, &PkceCodes) -> Result<TokenResponse, AuthError>,
    N: FnOnce() -> Result<u64, AuthError>,
{
    let redirect_uri = format!("http://localhost:{DEFAULT_PORT}/auth/callback");
    run_authorization(
        auth_path,
        &redirect_uri,
        launch_browser,
        await_callback,
        exchange_code,
        now_ms,
    )
}

pub fn authorize_and_store<P: AsRef<Path>>(auth_path: P) -> Result<(), AuthError> {
    let listener = bind_listener()?;
    let port = listener
        .local_addr()
        .map_err(|err| AuthError::OAuth(format!("failed to read OAuth callback port: {err}")))?
        .port();
    let redirect_uri = format!("http://localhost:{port}/auth/callback");
    run_authorization(
        auth_path,
        &redirect_uri,
        open_browser,
        |state| wait_for_callback(listener, state),
        exchange_code_for_tokens,
        current_time_ms,
    )
}

pub async fn refresh_oauth_record<P, F, Fut>(
    auth_path: P,
    _access: SecretValue,
    refresh: SecretValue,
    _expires: u64,
    account_id: Option<String>,
    now_ms: u64,
    refresh_tokens: F,
) -> Result<RefreshedOAuthRecord, AuthError>
where
    P: AsRef<Path>,
    F: FnOnce(&str) -> Fut,
    Fut: Future<Output = Result<RefreshTokenResponse, AuthError>>,
{
    let tokens = refresh_tokens(refresh.expose_secret()).await?;
    let next_refresh = tokens
        .refresh_token
        .clone()
        .map(SecretValue::from)
        .unwrap_or(refresh);
    let next_expires = now_ms + tokens.expires_in.unwrap_or(3600) * 1000;
    let next_account_id =
        required_account_id(extract_account_id_from_refresh(&tokens).or(account_id))?;
    store_openai_oauth_record(
        auth_path,
        tokens.access_token.clone(),
        next_refresh.expose_secret().to_string(),
        next_expires,
        Some(next_account_id.clone()),
    )?;

    Ok(RefreshedOAuthRecord {
        access: SecretValue::from(tokens.access_token),
        refresh: next_refresh,
        expires: next_expires,
        account_id: next_account_id,
    })
}

pub async fn refresh_oauth_record_if_needed<P, F, Fut>(
    auth_path: P,
    access: SecretValue,
    refresh: SecretValue,
    expires: u64,
    account_id: Option<String>,
    now_ms: u64,
    refresh_tokens: F,
) -> Result<RefreshedOAuthRecord, AuthError>
where
    P: AsRef<Path>,
    F: FnOnce(&str) -> Fut,
    Fut: Future<Output = Result<RefreshTokenResponse, AuthError>>,
{
    if !should_refresh(expires, now_ms) {
        let account_id = required_account_id(account_id)?;
        return Ok(RefreshedOAuthRecord {
            access,
            refresh,
            expires,
            account_id,
        });
    }

    refresh_oauth_record(
        auth_path,
        access,
        refresh,
        expires,
        account_id,
        now_ms,
        refresh_tokens,
    )
    .await
}

pub fn current_time_ms() -> Result<u64, AuthError> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .map_err(|err| AuthError::OAuth(format!("system clock error: {err}")))
}

pub async fn refresh_access_token(refresh_token: &str) -> Result<RefreshTokenResponse, AuthError> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(TOKEN_EXCHANGE_TIMEOUT_SECS))
        .build()
        .map_err(|err| AuthError::OAuth(format!("failed to create OpenAI OAuth client: {err}")))?;
    let body = [
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh_token),
        ("client_id", CLIENT_ID),
    ];
    let response = client
        .post(format!("{ISSUER}/oauth/token"))
        .header("Content-Type", "application/x-www-form-urlencoded")
        .form(&body)
        .send()
        .await
        .map_err(|err| AuthError::OAuth(format!("OpenAI OAuth token refresh failed: {err}")))?;

    if !response.status().is_success() {
        return Err(AuthError::OAuth(format!(
            "OpenAI OAuth token refresh failed with status {}",
            response.status()
        )));
    }

    response
        .json()
        .await
        .map_err(|err| AuthError::OAuth(format!("invalid OpenAI OAuth refresh response: {err}")))
}

fn parse_jwt_claims(token: &str) -> Option<serde_json::Value> {
    let mut parts = token.split('.');
    let (_header, payload, _sig) = match (parts.next(), parts.next(), parts.next()) {
        (Some(header), Some(payload), Some(sig))
            if !header.is_empty() && !payload.is_empty() && !sig.is_empty() =>
        {
            (header, payload, sig)
        }
        _ => return None,
    };

    let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload)
        .ok()?;
    serde_json::from_slice(&payload).ok()
}

fn extract_account_id_from_claims(claims: serde_json::Value) -> Option<String> {
    claims
        .get("chatgpt_account_id")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            claims
                .get("https://api.openai.com/auth")
                .and_then(|value| value.get("chatgpt_account_id"))
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
        })
}

fn extract_account_id_from_refresh(tokens: &RefreshTokenResponse) -> Option<String> {
    tokens
        .id_token
        .as_deref()
        .and_then(parse_jwt_claims)
        .and_then(extract_account_id_from_claims)
        .or_else(|| parse_jwt_claims(&tokens.access_token).and_then(extract_account_id_from_claims))
}

fn should_refresh(expires: u64, now_ms: u64) -> bool {
    expires <= now_ms.saturating_add(REFRESH_WINDOW_MS)
}

fn generate_pkce() -> PkceCodes {
    let verifier = format!(
        "{}{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    let digest = Sha256::digest(verifier.as_bytes());
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest);
    PkceCodes {
        verifier,
        challenge,
    }
}

fn generate_state() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

fn bind_listener() -> Result<TcpListener, AuthError> {
    TcpListener::bind(("127.0.0.1", DEFAULT_PORT))
        .or_else(|_| TcpListener::bind(("127.0.0.1", FALLBACK_PORT)))
        .map_err(|err| {
            AuthError::OAuth(format!("failed to bind local OAuth callback server: {err}"))
        })
}

fn wait_for_callback(listener: TcpListener, expected_state: &str) -> Result<String, AuthError> {
    listener.set_nonblocking(true).map_err(|err| {
        AuthError::OAuth(format!("failed to configure OAuth callback server: {err}"))
    })?;

    let deadline = std::time::Instant::now() + Duration::from_secs(CALLBACK_TIMEOUT_SECS);
    loop {
        let (mut stream, _) = loop {
            match listener.accept() {
                Ok(stream) => break stream,
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    if std::time::Instant::now() >= deadline {
                        return Err(AuthError::OAuth(
                            "timed out waiting for OpenAI OAuth callback".to_string(),
                        ));
                    }
                    thread::sleep(Duration::from_millis(50));
                }
                Err(err) => {
                    return Err(AuthError::OAuth(format!(
                        "failed to receive OAuth callback: {err}"
                    )));
                }
            }
        };
        stream
            .set_read_timeout(Some(Duration::from_secs(CALLBACK_TIMEOUT_SECS)))
            .map_err(|err| {
                AuthError::OAuth(format!("failed to set OAuth callback timeout: {err}"))
            })?;

        let mut buffer = [0_u8; 8192];
        let size = stream
            .read(&mut buffer)
            .map_err(|err| AuthError::OAuth(format!("failed to read OAuth callback: {err}")))?;
        let request = String::from_utf8_lossy(&buffer[..size]);
        let path = request
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .ok_or_else(|| AuthError::OAuth("invalid OAuth callback request".to_string()))?;
        let callback_url = format!("http://localhost{path}");

        let parsed = parse_callback_url(&callback_url, expected_state);
        let body = match &parsed {
            Ok(_) => html_success().to_string(),
            Err(err) => html_error(&err.to_string()),
        };
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let _ = stream.write_all(response.as_bytes());

        if parsed.is_ok() {
            return Ok(callback_url);
        }

        continue;
    }
}

fn exchange_code_for_tokens(
    code: &str,
    redirect_uri: &str,
    pkce: &PkceCodes,
) -> Result<TokenResponse, AuthError> {
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(TOKEN_EXCHANGE_TIMEOUT_SECS))
        .build()
        .map_err(|err| AuthError::OAuth(format!("failed to create OpenAI OAuth client: {err}")))?;
    let body = [
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", redirect_uri),
        ("client_id", CLIENT_ID),
        ("code_verifier", &pkce.verifier),
    ];
    let response = client
        .post(format!("{ISSUER}/oauth/token"))
        .header("Content-Type", "application/x-www-form-urlencoded")
        .form(&body)
        .send()
        .map_err(|err| AuthError::OAuth(format!("OpenAI OAuth token exchange failed: {err}")))?;

    if !response.status().is_success() {
        return Err(AuthError::OAuth(format!(
            "OpenAI OAuth token exchange failed with status {}",
            response.status()
        )));
    }

    response
        .json()
        .map_err(|err| AuthError::OAuth(format!("invalid OpenAI OAuth token response: {err}")))
}

fn open_browser(auth_url: &str) -> Result<(), AuthError> {
    #[cfg(target_os = "macos")]
    let mut command = {
        let mut cmd = Command::new("open");
        cmd.arg(auth_url);
        cmd
    };

    #[cfg(target_os = "linux")]
    let mut command = {
        let mut cmd = Command::new("xdg-open");
        cmd.arg(auth_url);
        cmd
    };

    #[cfg(target_os = "windows")]
    let mut command = {
        let mut cmd = Command::new("cmd");
        cmd.args(["/C", "start", auth_url]);
        cmd
    };

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    let mut command = {
        return Err(AuthError::OAuth(format!(
            "unsupported platform for browser launch; open this URL manually: {auth_url}"
        )));
    };

    command
        .status()
        .map_err(|err| AuthError::OAuth(format!("failed to open browser for OpenAI OAuth: {err}")))
        .and_then(|status| {
            if status.success() {
                Ok(())
            } else {
                Err(AuthError::OAuth(format!(
                    "failed to open browser for OpenAI OAuth; open this URL manually: {auth_url}"
                )))
            }
        })
}

fn html_success() -> &'static str {
    "<!doctype html><html><body><h1>Authorization Successful</h1><p>You can close this window and return to Miso.</p></body></html>"
}

fn html_error(error: &str) -> String {
    format!(
        "<!doctype html><html><body><h1>Authorization Failed</h1><p>{}</p></body></html>",
        escape_html(error)
    )
}

fn escape_html(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpStream;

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

        let refreshed = refresh_oauth_record_if_needed(
            &path,
            secret("old-access"),
            secret("old-refresh"),
            1_000,
            Some("acct-1".to_string()),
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
            RefreshedOAuthRecord {
                access: secret("new-access"),
                refresh: secret("new-refresh"),
                expires: 3_601_000,
                account_id: "acct-2".to_string(),
            }
        );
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
                invalid
                    .write_all(
                        b"GET /auth/callback?code=bad&state=wrong HTTP/1.1\r\nHost: localhost\r\n\r\n",
                    )
                    .unwrap();
                let mut response = String::new();
                invalid.read_to_string(&mut response).unwrap();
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

        let callback = wait_for_callback(listener, &state).unwrap();
        sender.join().unwrap();

        assert_eq!(
            callback,
            format!("http://localhost/auth/callback?code=good&state={state}")
        );
    }
}
