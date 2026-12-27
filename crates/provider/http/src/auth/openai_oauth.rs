use crate::auth::{
    AuthError, AuthRecord, OAuthCredentials, OPENAI_OAUTH_PROVIDER, REDACTED, SecretValue,
    load_auth_store, store_openai_oauth_record, usable_secret,
};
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

pub(crate) const CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
pub(crate) const ISSUER: &str = "https://auth.openai.com";
const JWT_ISSUERS: &[&str] = &["https://auth0.openai.com/", "https://auth.openai.com"];
pub(crate) const DEFAULT_PORT: u16 = 1455;
pub(crate) const FALLBACK_PORT: u16 = 1457;
pub(crate) const CALLBACK_TIMEOUT_SECS: u64 = 300;
/// How long one connection may stay silent before the next is served.
const CALLBACK_READ_TIMEOUT: Duration = Duration::from_secs(2);
pub(crate) const TOKEN_EXCHANGE_TIMEOUT_SECS: u64 = 30;
pub(crate) const REFRESH_WINDOW_MS: u64 = 5 * 60 * 1000;

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct PkceCodes {
    pub verifier: String,
    pub challenge: String,
}

impl std::fmt::Debug for PkceCodes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PkceCodes")
            .field("verifier", &REDACTED)
            .field("challenge", &self.challenge)
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct TokenResponse {
    pub id_token: String,
    pub access_token: String,
    pub refresh_token: String,
    pub expires_in: Option<u64>,
}

impl std::fmt::Debug for TokenResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenResponse")
            .field("id_token", &REDACTED)
            .field("access_token", &REDACTED)
            .field("refresh_token", &REDACTED)
            .field("expires_in", &self.expires_in)
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq, Deserialize)]
pub struct RefreshTokenResponse {
    pub id_token: Option<String>,
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_in: Option<u64>,
}

impl std::fmt::Debug for RefreshTokenResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RefreshTokenResponse")
            .field("id_token", &self.id_token.as_ref().map(|_| REDACTED))
            .field("access_token", &REDACTED)
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| REDACTED),
            )
            .field("expires_in", &self.expires_in)
            .finish()
    }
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

pub(crate) fn validate_openai_jwt(token: &str, jwks: &JwkSet) -> Result<Value, AuthError> {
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

pub(crate) fn fetch_openai_jwks() -> Result<JwkSet, AuthError> {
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

pub(crate) fn build_authorize_url(redirect_uri: &str, pkce: &PkceCodes, state: &str) -> String {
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

pub(crate) fn extract_account_id(tokens: &TokenResponse) -> Option<String> {
    parse_jwt_claims(&tokens.id_token)
        .and_then(extract_account_id_from_claims)
        .or_else(|| parse_jwt_claims(&tokens.access_token).and_then(extract_account_id_from_claims))
}

#[cfg(test)]
pub(crate) fn parse_callback_url(
    callback_url: &str,
    expected_state: &str,
) -> Result<String, AuthError> {
    parse_callback_url_for_redirect(callback_url, None, expected_state)
}

pub(crate) fn parse_callback_url_for_redirect(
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
        |state| {
            wait_for_callback(
                listener,
                state,
                "/auth/callback",
                Duration::from_secs(CALLBACK_TIMEOUT_SECS),
            )
        },
        exchange_code_for_tokens,
        current_time_ms,
        Some(&jwks),
    )
}

/// Fails unless the stored login is still the one whose `refresh` token is being spent. A logout
/// removes it and a new login replaces it, even one to the same account; a refresh must overwrite
/// neither.
fn ensure_still_logged_in<P: AsRef<Path>>(
    auth_path: P,
    refresh: &SecretValue,
) -> Result<(), AuthError> {
    let problem = match load_auth_store(auth_path)?.get(OPENAI_OAUTH_PROVIDER) {
        Some(AuthRecord::OAuth {
            refresh: stored, ..
        }) if stored == refresh => return Ok(()),
        Some(_) => "the OpenAI login changed; run /restart to use the new one",
        None => "OpenAI login was removed; run `miso auth openai`",
    };
    Err(AuthError::MissingCredentials(problem.to_string()))
}

pub(crate) async fn refresh_oauth_record<P, F, Fut>(
    auth_path: P,
    refresh: SecretValue,
    account_id: String,
    now_ms: u64,
    refresh_tokens: F,
) -> Result<OAuthCredentials, AuthError>
where
    P: AsRef<Path>,
    F: FnOnce(&str) -> Fut,
    Fut: Future<Output = Result<RefreshTokenResponse, AuthError>>,
{
    ensure_still_logged_in(&auth_path, &refresh)?;
    let tokens = refresh_tokens(refresh.expose_secret()).await?;
    let access = usable_secret(Some(tokens.access_token)).ok_or_else(|| {
        AuthError::OAuth("OpenAI OAuth refresh returned no access token".to_string())
    })?;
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
    // `account_id` is already required by this point (parsed once into
    // `OAuthCredentials` by the caller), so there is nothing left to check.
    // The user may have logged out, or in again, while the request ran.
    // shortcut: `auth.json` has no lock, so a login or logout between this check and the write
    // is lost; lock the file if that is ever seen.
    ensure_still_logged_in(&auth_path, &refresh)?;
    let next_refresh = usable_secret(tokens.refresh_token).unwrap_or(refresh);
    store_openai_oauth_record(
        auth_path,
        access.expose_secret().to_string(),
        next_refresh.expose_secret().to_string(),
        next_expires,
        Some(account_id.clone()),
    )?;

    Ok(OAuthCredentials {
        access,
        refresh: next_refresh,
        expires: next_expires,
        account_id,
    })
}

pub(crate) async fn refresh_oauth_record_if_needed<P, F, Fut>(
    auth_path: P,
    credentials: OAuthCredentials,
    now_ms: u64,
    refresh_tokens: F,
) -> Result<OAuthCredentials, AuthError>
where
    P: AsRef<Path>,
    F: FnOnce(&str) -> Fut,
    Fut: Future<Output = Result<RefreshTokenResponse, AuthError>>,
{
    if !credentials.needs_refresh(now_ms) {
        return Ok(credentials);
    }

    refresh_oauth_record(
        auth_path,
        credentials.refresh,
        credentials.account_id,
        now_ms,
        refresh_tokens,
    )
    .await
}

pub(crate) fn current_time_ms() -> Result<u64, AuthError> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .map_err(|err| AuthError::OAuth(format!("system clock error: {err}")))
}

pub(crate) async fn refresh_access_token(
    refresh_token: &str,
) -> Result<RefreshTokenResponse, AuthError> {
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

pub(crate) fn should_refresh(expires: u64, now_ms: u64) -> bool {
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
    timeout: Duration,
) -> Result<String, AuthError> {
    listener.set_nonblocking(true).map_err(|err| {
        AuthError::OAuth(format!("failed to configure OAuth callback server: {err}"))
    })?;

    let deadline = std::time::Instant::now() + timeout;
    loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return Err(AuthError::OAuth(
                "timed out waiting for OpenAI OAuth callback".to_string(),
            ));
        }
        let mut stream = match listener.accept() {
            Ok((stream, _)) => stream,
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(50));
                continue;
            }
            Err(err) => {
                return Err(AuthError::OAuth(format!(
                    "failed to receive OAuth callback: {err}"
                )));
            }
        };
        stream.set_nonblocking(false).map_err(|err| {
            AuthError::OAuth(format!("failed to configure OAuth callback stream: {err}"))
        })?;

        let mut buffer = [0_u8; 8192];
        // Browsers open spare connections: one closed, reset or silent is not the callback. On
        // macOS a reset one already fails to take the timeout.
        let read = stream
            .set_read_timeout(Some(left.min(CALLBACK_READ_TIMEOUT)))
            .and_then(|()| stream.read(&mut buffer));
        let size = match read {
            Ok(0) | Err(_) => continue,
            Ok(size) => size,
        };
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

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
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
mod tests;
