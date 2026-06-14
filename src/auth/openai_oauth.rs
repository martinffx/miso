use crate::auth::{AuthError, SecretValue, store_openai_oauth_record};
use base64::Engine;
use jsonwebtoken::jwk::JwkSet;
use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode, decode_header};
use serde::Deserialize;
use serde_json::Value;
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
const JWT_ISSUERS: &[&str] = &["https://auth0.openai.com/", "https://auth.openai.com"];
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

#[derive(Debug, Clone, PartialEq, Eq)]
struct JwtDebugSummary {
    parseable_claims: bool,
    issuer: Option<String>,
    audience_matches_client: Option<bool>,
    exp: Option<u64>,
    has_top_level_chatgpt_account_id: bool,
    has_nested_chatgpt_account_id: bool,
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
    jwks: Option<&JwkSet>,
) -> Result<(TokenResponse, String, u64), AuthError> {
    if parse_jwt_claims(&tokens.id_token).is_none()
        && parse_jwt_claims(&tokens.access_token).is_none()
    {
        return Err(AuthError::OAuth(
            "invalid OpenAI OAuth token response".to_string(),
        ));
    }

    let account_id = match jwks {
        Some(jwks) => {
            let claims = validate_openai_jwt(&tokens.id_token, jwks)?;
            required_account_id(extract_account_id_from_claims(claims))?
        }
        None => required_account_id(extract_account_id(&tokens))?,
    };
    let expires_in = tokens.expires_in.unwrap_or(3600);
    let expires = now_ms
        .checked_add(
            expires_in
                .checked_mul(1000)
                .ok_or_else(|| AuthError::OAuth("expires_in overflow".to_string()))?,
        )
        .ok_or_else(|| AuthError::OAuth("expires_in overflow".to_string()))?;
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

pub fn validate_openai_jwt(token: &str, jwks: &JwkSet) -> Result<Value, AuthError> {
    let header = decode_header(token)
        .map_err(|err| AuthError::OAuth(format!("invalid OpenAI JWT header: {err}")))?;

    let kid = header
        .kid
        .ok_or_else(|| AuthError::OAuth("OpenAI JWT missing kid header".to_string()))?;

    let jwk = jwks
        .find(&kid)
        .ok_or_else(|| AuthError::OAuth(format!("OpenAI JWT kid '{kid}' not found in JWKS")))?;

    let key = DecodingKey::from_jwk(jwk)
        .map_err(|err| AuthError::OAuth(format!("invalid OpenAI JWT key: {err}")))?;

    let summary = summarize_jwt_claims(token);
    let issuer = summary.issuer.as_deref().unwrap_or("<missing>");
    tracing::debug!(
        kid = %kid,
        alg = ?header.alg,
        parseable_claims = summary.parseable_claims,
        issuer,
        audience_matches_client = ?summary.audience_matches_client,
        exp = ?summary.exp,
        has_top_level_chatgpt_account_id = summary.has_top_level_chatgpt_account_id,
        has_nested_chatgpt_account_id = summary.has_nested_chatgpt_account_id,
        "validating OpenAI JWT"
    );

    let mut validation = Validation::new(Algorithm::RS256);
    validation.set_issuer(JWT_ISSUERS);
    validation.set_audience(&[CLIENT_ID]);
    validation.set_required_spec_claims(&["iss", "aud", "exp"]);

    let data = decode::<Value>(token, &key, &validation).map_err(|err| {
        tracing::debug!(
            error = %err,
            kid = %kid,
            alg = ?header.alg,
            parseable_claims = summary.parseable_claims,
            issuer,
            audience_matches_client = ?summary.audience_matches_client,
            exp = ?summary.exp,
            has_top_level_chatgpt_account_id = summary.has_top_level_chatgpt_account_id,
            has_nested_chatgpt_account_id = summary.has_nested_chatgpt_account_id,
            "OpenAI JWT validation rejected token"
        );
        AuthError::OAuth(format!("OpenAI JWT validation failed: {err}"))
    })?;

    Ok(data.claims)
}

pub fn fetch_openai_jwks() -> Result<JwkSet, AuthError> {
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(TOKEN_EXCHANGE_TIMEOUT_SECS))
        .build()
        .map_err(|err| AuthError::OAuth(format!("failed to create JWKS client: {err}")))?;
    let response = client
        .get("https://auth.openai.com/.well-known/jwks.json")
        .send()
        .map_err(|err| AuthError::OAuth(format!("failed to fetch OpenAI JWKS: {err}")))?;
    if !response.status().is_success() {
        return Err(AuthError::OAuth(format!(
            "failed to fetch OpenAI JWKS: {}",
            response.status()
        )));
    }
    response
        .json()
        .map_err(|err| AuthError::OAuth(format!("invalid OpenAI JWKS response: {err}")))
}

fn run_authorization<P, L, A, E, N>(
    auth_path: P,
    redirect_uri: &str,
    launch_browser: L,
    await_callback: A,
    exchange_code: E,
    now_ms: N,
    jwks: Option<&JwkSet>,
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
    let code = parse_callback_url_for_redirect(&callback_url, Some(redirect_uri), &state)?;
    let tokens = exchange_code(&code, redirect_uri, &pkce)?;
    let (tokens, account_id, expires) = validated_token_response(tokens, now_ms()?, jwks)?;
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
    parse_callback_url_for_redirect(callback_url, None, expected_state)
}

pub fn parse_callback_url_for_redirect(
    callback_url: &str,
    expected_redirect_uri: Option<&str>,
    expected_state: &str,
) -> Result<String, AuthError> {
    let url = Url::parse(callback_url)
        .map_err(|err| AuthError::OAuth(format!("invalid OpenAI OAuth callback URL: {err}")))?;

    if let Some(expected_redirect) = expected_redirect_uri {
        let expected = Url::parse(expected_redirect)
            .map_err(|err| AuthError::OAuth(format!("invalid expected redirect URI: {err}")))?;
        if url.scheme() != expected.scheme()
            || url.host() != expected.host()
            || url.port_or_known_default() != expected.port_or_known_default()
            || url.path() != expected.path()
        {
            return Err(AuthError::OAuth(format!(
                "unexpected OAuth callback path: got {} but expected {}",
                url.path(),
                expected.path()
            )));
        }
    }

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

#[cfg(test)]
fn complete_authorization<P, L, A, E, N>(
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
        None,
    )
}

pub fn authorize_and_store<P: AsRef<Path>>(auth_path: P) -> Result<(), AuthError> {
    let listener = bind_listener()?;
    let port = listener
        .local_addr()
        .map_err(|err| AuthError::OAuth(format!("failed to read OAuth callback port: {err}")))?
        .port();
    let redirect_uri = format!("http://localhost:{port}/auth/callback");
    let jwks = fetch_openai_jwks()?;
    run_authorization(
        auth_path,
        &redirect_uri,
        open_browser,
        |state| wait_for_callback(listener, state, "/auth/callback"),
        exchange_code_for_tokens,
        current_time_ms,
        Some(&jwks),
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
    let expires_in = tokens.expires_in.unwrap_or(3600);
    let next_expires = now_ms
        .checked_add(
            expires_in
                .checked_mul(1000)
                .ok_or_else(|| AuthError::OAuth("expires_in overflow".to_string()))?,
        )
        .ok_or_else(|| AuthError::OAuth("expires_in overflow".to_string()))?;
    // Keep the previously verified account_id during refresh. The token
    // endpoint response is trusted over HTTPS, but we do not re-run JWKS
    // verification here before considering claim-derived account changes.
    let next_account_id = required_account_id(account_id)?;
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
    // Keep OAuth refresh failures explicit for now. If the token endpoint
    // proves flaky, add bounded retry and safe error-body parsing here.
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

fn summarize_jwt_claims(token: &str) -> JwtDebugSummary {
    let Some(claims) = parse_jwt_claims(token) else {
        return JwtDebugSummary {
            parseable_claims: false,
            issuer: None,
            audience_matches_client: None,
            exp: None,
            has_top_level_chatgpt_account_id: false,
            has_nested_chatgpt_account_id: false,
        };
    };

    let audience_matches_client = match claims.get("aud") {
        Some(Value::String(aud)) => Some(aud == CLIENT_ID),
        Some(Value::Array(values)) => Some(
            values
                .iter()
                .any(|value| value.as_str().is_some_and(|aud| aud == CLIENT_ID)),
        ),
        Some(_) => Some(false),
        None => None,
    };

    JwtDebugSummary {
        parseable_claims: true,
        issuer: claims
            .get("iss")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        audience_matches_client,
        exp: claims.get("exp").and_then(serde_json::Value::as_u64),
        has_top_level_chatgpt_account_id: claims
            .get("chatgpt_account_id")
            .and_then(serde_json::Value::as_str)
            .is_some(),
        has_nested_chatgpt_account_id: claims
            .get("https://api.openai.com/auth")
            .and_then(|value| value.get("chatgpt_account_id"))
            .and_then(serde_json::Value::as_str)
            .is_some(),
    }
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

fn wait_for_callback(
    listener: TcpListener,
    expected_state: &str,
    expected_path: &str,
) -> Result<String, AuthError> {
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
        let parts: Vec<&str> = request
            .lines()
            .next()
            .ok_or_else(|| AuthError::OAuth("invalid OAuth callback request".to_string()))?
            .split_whitespace()
            .collect();

        if parts.len() < 2 || parts[0] != "GET" {
            let _ = stream.write_all(
                b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
            continue;
        }

        let path = parts[1];
        let port = listener.local_addr().unwrap().port();
        let callback_url = format!("http://localhost:{port}{path}");
        let redirect_uri = format!("http://localhost:{port}{expected_path}");

        let parsed =
            parse_callback_url_for_redirect(&callback_url, Some(&redirect_uri), expected_state);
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

        // If the state was valid but there was an error (like access_denied), return immediately
        if let Err(err) = &parsed
            && err.to_string().contains("callback failed")
        {
            return Err(AuthError::OAuth(err.to_string()));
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
                account_id: "acct-1".to_string(),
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

        let callback = wait_for_callback(listener, &state, "/auth/callback").unwrap();
        sender.join().unwrap();

        assert_eq!(
            callback,
            format!("http://localhost:{port}/auth/callback?code=good&state={state}")
        );
    }

    #[test]
    fn callback_listener_returns_provider_error_immediately_for_valid_state_error_callback() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = "expected-state".to_string();

        let sender = std::thread::spawn({
            let state = state.clone();
            move || {
                let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
                let request = format!(
                    "GET /auth/callback?error=access_denied&error_description=Nope&state={state} HTTP/1.1\r\nHost: localhost\r\n\r\n"
                );
                stream.write_all(request.as_bytes()).unwrap();
                let mut response = String::new();
                if stream.read_to_string(&mut response).is_ok() {
                    assert!(response.contains("Authorization Failed"));
                }
            }
        });

        let err = wait_for_callback(listener, &state, "/auth/callback").unwrap_err();
        sender.join().unwrap();

        assert!(err.to_string().contains("Nope"));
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
}
