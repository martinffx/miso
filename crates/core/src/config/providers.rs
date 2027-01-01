//! Provider definitions: where a Provider Profile sends requests and over which Endpoint.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use http::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE};
use http::{HeaderMap, HeaderName, HeaderValue};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};
use uuid::Uuid;

use super::{
    AcpProfile, CLAUDE_AGENT_PROVIDER, LEGACY_OPENAI_PROVIDER, ModelId, OPENAI_API_KEY_PROVIDER,
    OPENAI_OAUTH_PROVIDER, OPENROUTER_PROVIDER,
};
use crate::provider::RESPONSES_BODY_FIELDS;
use crate::provider::{CHAT_OWNED_BODY_FIELDS, ReasoningField};

/// The names a configured `[providers.<name>]` table entry may not use.
const RESERVED_NAMES: [&str; 5] = [
    CLAUDE_AGENT_PROVIDER,
    LEGACY_OPENAI_PROVIDER,
    OPENROUTER_PROVIDER,
    OPENAI_OAUTH_PROVIDER,
    OPENAI_API_KEY_PROVIDER,
];

/// The config keys that apply only to the Chat Completions Endpoint.
const CHAT_SWITCH_KEYS: [&str; 3] = ["reasoning_field", "token_limit_field", "stream_usage"];

/// The keys a `[providers.<name>]` table may set.
const PROVIDER_ENTRY_KEYS: [&str; 11] = [
    "url",
    "endpoint",
    "credential",
    "credential_header",
    "models_dev",
    "models",
    "headers",
    "body",
    "reasoning_field",
    "token_limit_field",
    "stream_usage",
];

/// Response keys that would make a call rely on server-held conversation state (ADR-0010).
const RESPONSES_STATEFUL_BODY_FIELDS: [&str; 2] = ["previous_response_id", "conversation"];

/// The built-in `openai` profile's default model.
const OPENAI_DEFAULT_MODEL: &str = "openai/gpt-6.2-sol";
/// The built-in `openrouter` profile's default model.
const OPENROUTER_DEFAULT_MODEL: &str = "openrouter/deepseek/deepseek-v4.1-flash-1214";

/// Model names of each models.dev provider, alphabetically. It holds plain names and no Provider
/// types, so the UI may use it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModelNames {
    providers: BTreeMap<String, Vec<String>>,
}

impl ModelNames {
    /// Builds the map, dropping blank model names, sorting each provider's names alphabetically
    /// and dropping duplicates.
    pub fn new(providers: BTreeMap<String, Vec<String>>) -> Self {
        let providers = providers
            .into_iter()
            .map(|(provider, mut names)| {
                names.retain(|name| !name.trim().is_empty());
                names.sort();
                names.dedup();
                (provider, names)
            })
            .collect();
        Self { providers }
    }

    /// The model names of models.dev provider `provider`, alphabetically; empty when absent.
    pub fn models(&self, provider: &str) -> &[String] {
        self.providers
            .get(provider)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }
}

/// The name of a Provider Profile: non-empty and without `/`, so it can be stored in a Session or
/// written as the first segment of a Model ID. Any such name is valid.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProviderId(Box<str>);

impl ProviderId {
    pub fn new(raw: &str) -> Result<Self, ProviderIdError> {
        if raw.is_empty() {
            return Err(ProviderIdError::Empty);
        }
        if raw.contains('/') {
            return Err(ProviderIdError::ContainsSlash(raw.to_string()));
        }
        Ok(Self(raw.into()))
    }

    /// Parses a provider name written in config or a Model ID: the legacy spellings of `openai`
    /// load as `openai`, and any other valid name stays itself.
    pub fn from_spelling(raw: &str) -> Result<Self, ProviderIdError> {
        match raw {
            OPENAI_OAUTH_PROVIDER | OPENAI_API_KEY_PROVIDER | LEGACY_OPENAI_PROVIDER => {
                Ok(Self(LEGACY_OPENAI_PROVIDER.into()))
            }
            _ => Self::new(raw),
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ProviderId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Serialize for ProviderId {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for ProviderId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Self::from_spelling(&raw).map_err(serde::de::Error::custom)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProviderIdError {
    #[error("provider name must not be empty")]
    Empty,
    #[error("provider name '{0}' must not contain '/'")]
    ContainsSlash(String),
}

/// The provider API family used for model interaction. The Chat Completions Endpoint carries its
/// switches, so they cannot be set on a Responses provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Endpoint {
    /// The `responses` API family.
    Responses,
    /// The `chat/completions` API family with its switches. `token_limit_field` is stored but has
    /// no effect until Miso sends an output-token limit.
    ChatCompletions {
        reasoning_field: Option<ReasoningField>,
        // review-decision: token_limit_field is parsed and documented but has no request effect — the approved schema deliberately reserves it until Miso sends an output-token limit. Reconsider if output-token limits are implemented or the provider-config schema is revised.
        token_limit_field: Option<String>,
        stream_usage: bool,
    },
}

impl Endpoint {
    /// A `chat_completions` Endpoint with every switch at its default: both reasoning fields are
    /// read, no token-limit field is named, and stream usage is requested.
    pub fn chat_completions() -> Self {
        Self::ChatCompletions {
            reasoning_field: None,
            token_limit_field: None,
            stream_usage: true,
        }
    }
}

impl FromStr for Endpoint {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw {
            "responses" => Ok(Self::Responses),
            "chat_completions" => Ok(Self::chat_completions()),
            other => Err(format!(
                "expected \"responses\" or \"chat_completions\", got '{other}'"
            )),
        }
    }
}

/// How the credential token is placed on each request.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum CredentialHeader {
    /// `Authorization: Bearer <token>`.
    #[default]
    Bearer,
    /// The raw token in the named header, a valid HTTP header name parsed at config load.
    Named(HeaderName),
}

/// Which kind of Provider Profile a Provider Definition belongs to: a built-in profile, which
/// carries its default model, or a configured profile, which names the environment variable that
/// holds its token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderDefinitionKind {
    BuiltIn { default_model: ModelId },
    Configured { credential: Box<str> },
}

/// A Provider Profile's base URL, Endpoint, credential placement and source, models.dev mapping,
/// extra models, extra request headers and extra top-level request-body fields. The Endpoint
/// carries the Chat Completions switches. Parsed once at config load.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderDefinition {
    base_url: String,
    endpoint: Endpoint,
    credential_header: CredentialHeader,
    kind: ProviderDefinitionKind,
    models_dev: Vec<String>,
    models: Vec<String>,
    extra_headers: Vec<(HeaderName, HeaderValue)>,
    extra_body: Map<String, Value>,
    url_override: bool,
}

impl ProviderDefinition {
    fn from_kind(
        base_url: impl Into<String>,
        endpoint: Endpoint,
        kind: ProviderDefinitionKind,
    ) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            endpoint,
            credential_header: CredentialHeader::Bearer,
            kind,
            models_dev: Vec::new(),
            models: Vec::new(),
            extra_headers: Vec::new(),
            extra_body: Map::new(),
            url_override: false,
        }
    }

    /// A built-in Provider Profile's definition, starting on `default_model`. It sends its
    /// credential as `Authorization: Bearer <token>`.
    pub fn built_in(
        base_url: impl Into<String>,
        endpoint: Endpoint,
        default_model: ModelId,
    ) -> Self {
        Self::from_kind(
            base_url,
            endpoint,
            ProviderDefinitionKind::BuiltIn { default_model },
        )
    }

    /// A configured profile's definition: its token comes from `credential`, an environment
    /// variable name.
    pub fn configured(
        base_url: impl Into<String>,
        endpoint: Endpoint,
        credential: impl Into<String>,
    ) -> Self {
        Self::from_kind(
            base_url,
            endpoint,
            ProviderDefinitionKind::Configured {
                credential: credential.into().into_boxed_str(),
            },
        )
    }

    /// Replaces the base URL with a built-in profile's URL override.
    fn set_url_override(&mut self, base_url: impl Into<String>) {
        self.base_url = base_url.into().trim_end_matches('/').to_string();
        self.url_override = true;
    }

    fn with_models_dev(mut self, models_dev: Vec<String>) -> Self {
        self.models_dev = models_dev;
        self
    }

    fn with_models(mut self, models: Vec<String>) -> Self {
        self.models = models;
        self
    }

    pub fn with_credential_header(mut self, credential_header: CredentialHeader) -> Self {
        self.credential_header = credential_header;
        self
    }

    pub fn with_extra_headers(mut self, extra_headers: Vec<(HeaderName, HeaderValue)>) -> Self {
        self.extra_headers = extra_headers;
        self
    }

    pub fn with_extra_body(mut self, extra_body: Map<String, Value>) -> Self {
        self.extra_body = extra_body;
        self
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    pub fn credential_header(&self) -> &CredentialHeader {
        &self.credential_header
    }

    pub fn kind(&self) -> &ProviderDefinitionKind {
        &self.kind
    }

    /// The models.dev providers this profile maps to, in order.
    pub fn models_dev(&self) -> &[String] {
        &self.models_dev
    }

    /// The extra request headers this profile sends: configured headers except any name Miso
    /// sets itself (the credential, `Accept`, `Content-Type`), which win over an extra header
    /// of the same name.
    pub fn extra_headers(&self) -> Vec<(HeaderName, HeaderValue)> {
        let is_miso_own = |name: &HeaderName| {
            let credential = match &self.credential_header {
                CredentialHeader::Bearer => &AUTHORIZATION,
                CredentialHeader::Named(name) => name,
            };
            name == credential || name == ACCEPT || name == CONTENT_TYPE
        };
        self.extra_headers
            .iter()
            .filter(|(name, _)| !is_miso_own(name))
            .cloned()
            .collect()
    }

    /// The extra top-level request-body fields this profile sends, merged last.
    pub fn extra_body(&self) -> &Map<String, Value> {
        &self.extra_body
    }

    /// The extra headers for one request: `{session_id}` in a value is replaced with
    /// `session_id`, and each value stays marked sensitive so it never appears in Debug output.
    pub fn resolve_extra_headers(
        headers: &[(HeaderName, HeaderValue)],
        session_id: Uuid,
    ) -> HeaderMap {
        let session_id = session_id.to_string();
        let mut resolved = HeaderMap::with_capacity(headers.len());
        for (name, value) in headers {
            // `parse_headers` accepts only visible ASCII (or a tab) in a configured extra
            // header value, so the bytes are valid UTF-8 and replacing `{session_id}` with a
            // UUID keeps them valid in a header value.
            let raw = String::from_utf8_lossy(value.as_bytes());
            let mut resolved_value =
                HeaderValue::from_str(&raw.replace("{session_id}", &session_id))
                    .expect("config load accepts only visible ASCII extra header values");
            resolved_value.set_sensitive(true);
            resolved.insert(name.clone(), resolved_value);
        }
        resolved
    }

    /// Whether a built-in profile's base URL came from a `[openrouter]` or `[openai]` override.
    pub fn is_url_override(&self) -> bool {
        self.url_override
    }

    /// The model names this profile lists: its models.dev mapping's names, then its extra models,
    /// each group alphabetically. A duplicate keeps its first place.
    pub fn model_names(&self, names: &ModelNames) -> Vec<String> {
        let mut mapping: Vec<String> = self
            .models_dev
            .iter()
            .flat_map(|provider| names.models(provider).iter().cloned())
            .collect();
        mapping.sort();
        mapping.dedup();
        let mut extra = self.models.clone();
        extra.sort();
        extra.dedup();
        for model in extra {
            if !mapping.contains(&model) {
                mapping.push(model);
            }
        }
        mapping
    }
}

/// The Provider Profiles this build knows: the built-in `openai` and `openrouter` definitions and
/// every configured `[providers.<name>]` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderTable {
    definitions: BTreeMap<ProviderId, ProviderDefinition>,
    acp: BTreeMap<ProviderId, AcpProfile>,
}

impl ProviderTable {
    /// The table holding only the two built-in Provider Profiles.
    pub fn built_in() -> Self {
        let definitions = BTreeMap::from([
            (
                ProviderId(LEGACY_OPENAI_PROVIDER.into()),
                ProviderDefinition::built_in(
                    "https://api.openai.com/v1",
                    Endpoint::Responses,
                    built_in_default_model(OPENAI_DEFAULT_MODEL),
                )
                .with_models_dev(vec![LEGACY_OPENAI_PROVIDER.to_string()]),
            ),
            (
                ProviderId(OPENROUTER_PROVIDER.into()),
                ProviderDefinition::built_in(
                    "https://openrouter.ai/api/v1",
                    Endpoint::Responses,
                    built_in_default_model(OPENROUTER_DEFAULT_MODEL),
                )
                .with_models_dev(vec![OPENROUTER_PROVIDER.to_string()]),
            ),
        ]);
        Self {
            definitions,
            acp: BTreeMap::new(),
        }
    }

    /// Builds the table from the raw `[providers]` table, applying the entry rules. An error names
    /// the faulty key.
    pub fn parse(raw: Option<&toml::Table>) -> Result<Self, String> {
        Self::parse_with_overrides(raw, None, None)
    }

    /// Builds the table from the raw `[providers]` table and the optional `[openrouter]` and
    /// `[openai]` URL override tables, applying the entry rules. An error names the faulty key.
    pub(crate) fn parse_with_overrides(
        raw: Option<&toml::Table>,
        openrouter: Option<&toml::Table>,
        openai: Option<&toml::Table>,
    ) -> Result<Self, String> {
        let mut table = Self::built_in();
        table.apply_url_override(OPENROUTER_PROVIDER, openrouter)?;
        table.apply_url_override(LEGACY_OPENAI_PROVIDER, openai)?;
        let Some(raw) = raw else {
            return Ok(table);
        };
        for (name, value) in raw {
            let (provider, entry, key) = parse_entry(name, value)?;
            match entry.get("type") {
                None => {
                    table
                        .definitions
                        .insert(provider, parse_http(name, entry, &key)?);
                }
                Some(kind) if kind.as_str() == Some("acp") => {
                    table
                        .acp
                        .insert(provider.clone(), AcpProfile::parse(provider, entry)?);
                }
                Some(_) => return Err(format!("{key}.type: expected 'acp'")),
            }
        }
        Ok(table)
    }

    fn apply_url_override(
        &mut self,
        profile: &str,
        override_table: Option<&toml::Table>,
    ) -> Result<(), String> {
        let Some(override_table) = override_table else {
            return Ok(());
        };
        for name in override_table.keys() {
            if name != "url" {
                return Err(format!("{profile}.{name}: unknown key"));
            }
        }
        let key = format!("{profile}.url");
        let raw = override_table
            .get("url")
            .ok_or_else(|| format!("{key}: missing"))?
            .as_str()
            .ok_or_else(|| format!("{key}: expected a string"))?;
        let url = parse_url(raw, &key)?;
        let provider = ProviderId::new(profile).expect("a built-in profile name is valid");
        if let Some(definition) = self.definitions.get_mut(&provider) {
            definition.set_url_override(url);
        }
        Ok(())
    }

    pub fn get(&self, provider: &ProviderId) -> Option<&ProviderDefinition> {
        self.definitions.get(provider)
    }

    pub fn acp(&self, provider: &ProviderId) -> Option<&AcpProfile> {
        self.acp.get(provider)
    }

    pub fn ids(&self) -> impl Iterator<Item = &ProviderId> {
        self.definitions.keys().chain(self.acp.keys())
    }

    /// Every HTTP profile in the table, in name order.
    pub fn iter(&self) -> impl Iterator<Item = (&ProviderId, &ProviderDefinition)> {
        self.definitions.iter()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn with_definition(&mut self, provider: ProviderId, definition: ProviderDefinition) {
        self.definitions.insert(provider, definition);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn override_built_in_url(&mut self, provider: ProviderId, base_url: impl Into<String>) {
        if let Some(definition) = self.definitions.get_mut(&provider) {
            definition.set_url_override(base_url);
        }
    }
}

fn parse_entry<'a>(
    name: &str,
    value: &'a toml::Value,
) -> Result<(ProviderId, &'a toml::Table, String), String> {
    let key = if name.is_empty() {
        "providers".to_string()
    } else {
        format!("providers.{name}")
    };
    if name.is_empty() {
        return Err(format!("{key}: provider name must not be empty"));
    }
    if RESERVED_NAMES.contains(&name) {
        return Err(format!("{key}: provider name '{name}' is reserved"));
    }
    let provider = ProviderId::new(name).map_err(|err| format!("{key}: {err}"))?;
    let table = value
        .as_table()
        .ok_or_else(|| format!("{key}: expected a table"))?;
    Ok((provider, table, key))
}

fn parse_http(name: &str, table: &toml::Table, key: &str) -> Result<ProviderDefinition, String> {
    for name in table.keys() {
        if !PROVIDER_ENTRY_KEYS.contains(&name.as_str()) {
            return Err(format!("{key}.{name}: unknown key"));
        }
    }
    let field = |name: &str| -> Result<&str, String> {
        let value = table
            .get(name)
            .ok_or_else(|| format!("{key}.{name}: missing"))?;
        value
            .as_str()
            .ok_or_else(|| format!("{key}.{name}: expected a string"))
    };
    let url = parse_url(field("url")?, &format!("{key}.url"))?;
    let endpoint = field("endpoint")?
        .parse::<Endpoint>()
        .map_err(|err| format!("{key}.endpoint: {err}"))?;
    let endpoint = match endpoint {
        Endpoint::Responses => {
            reject_chat_switches(table, key)?;
            Endpoint::Responses
        }
        Endpoint::ChatCompletions { .. } => parse_chat_switches(table, key)?,
    };
    let credential = field("credential")?;
    // Never echo the value: a pasted token must not reach the log or the picker.
    let mut chars = credential.chars();
    let is_env_name = chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !is_env_name {
        return Err(format!(
            "{key}.credential: must name an environment variable"
        ));
    }
    let models_dev =
        parse_string_list(table, key, "models_dev")?.unwrap_or_else(|| vec![name.to_string()]);
    let models = parse_string_list(table, key, "models")?.unwrap_or_default();
    let extra_headers = parse_headers(table, key)?;
    let extra_body = parse_body(table, key, &endpoint)?;
    let mut definition = ProviderDefinition::configured(url, endpoint, credential)
        .with_models_dev(models_dev)
        .with_models(models)
        .with_extra_headers(extra_headers)
        .with_extra_body(extra_body);
    if let Some(header) = table.get("credential_header") {
        let header = header
            .as_str()
            .ok_or_else(|| format!("{key}.credential_header: expected a string"))?;
        if header.trim().is_empty() {
            return Err(format!("{key}.credential_header: must not be empty"));
        }
        let header = HeaderName::from_bytes(header.as_bytes())
            .map_err(|err| format!("{key}.credential_header: {err}"))?;
        if header == ACCEPT || header == CONTENT_TYPE {
            return Err(format!(
                "{key}.credential_header: Miso sets this header itself and it cannot carry the credential"
            ));
        }
        definition = definition.with_credential_header(CredentialHeader::Named(header));
    }
    Ok(definition)
}

fn built_in_default_model(raw: &str) -> ModelId {
    raw.parse()
        .expect("a built-in default model is a valid Model ID")
}

/// Rejects a Chat Completions switch set on a Responses provider, naming the key.
fn reject_chat_switches(table: &toml::Table, key: &str) -> Result<(), String> {
    for field in CHAT_SWITCH_KEYS {
        if table.contains_key(field) {
            return Err(format!(
                "{key}.{field}: applies only to a chat_completions provider"
            ));
        }
    }
    Ok(())
}

/// Reads the Chat Completions switches from the entry, defaulting each one.
fn parse_chat_switches(table: &toml::Table, key: &str) -> Result<Endpoint, String> {
    let reasoning_field = match table.get("reasoning_field") {
        None => None,
        Some(value) => {
            let path = format!("{key}.reasoning_field");
            let raw = value
                .as_str()
                .ok_or_else(|| format!("{path}: expected a string"))?;
            let field = raw
                .parse::<ReasoningField>()
                .map_err(|err| format!("{path}: {err}"))?;
            Some(field)
        }
    };
    let token_limit_field = match table.get("token_limit_field") {
        None => None,
        Some(value) => {
            let path = format!("{key}.token_limit_field");
            let raw = value
                .as_str()
                .ok_or_else(|| format!("{path}: expected a string"))?;
            Some(raw.to_string())
        }
    };
    let stream_usage = match table.get("stream_usage") {
        None => true,
        Some(value) => {
            let path = format!("{key}.stream_usage");
            value
                .as_bool()
                .ok_or_else(|| format!("{path}: expected a boolean"))?
        }
    };
    Ok(Endpoint::ChatCompletions {
        reasoning_field,
        token_limit_field,
        stream_usage,
    })
}

/// Reads the optional `headers` table from the entry, parsing each header name and value once.
/// An error names `key.headers.<header>`.
fn parse_headers(table: &toml::Table, key: &str) -> Result<Vec<(HeaderName, HeaderValue)>, String> {
    let Some(value) = table.get("headers") else {
        return Ok(Vec::new());
    };
    let path = format!("{key}.headers");
    let entries = value
        .as_table()
        .ok_or_else(|| format!("{path}: expected a table"))?;
    let mut headers = Vec::with_capacity(entries.len());
    for (name, value) in entries {
        let entry_path = format!("{path}.{name}");
        let name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|err| format!("{entry_path}: {err}"))?;
        let raw = value
            .as_str()
            .ok_or_else(|| format!("{entry_path}: expected a string"))?;
        if !raw.bytes().all(is_visible_header_byte) {
            return Err(format!(
                "{entry_path}: header value must be visible ASCII or a tab"
            ));
        }
        let mut value = HeaderValue::from_str(raw).map_err(|err| format!("{entry_path}: {err}"))?;
        value.set_sensitive(true);
        headers.push((name, value));
    }
    Ok(headers)
}

/// Whether `byte` may appear in a configured extra header value: visible ASCII (space through
/// `~`) or a tab. `HeaderValue::to_str` accepts exactly these bytes, so a value that passes
/// `parse_headers` never fails to convert back to a string.
fn is_visible_header_byte(byte: u8) -> bool {
    matches!(byte, b'\t' | 0x20..=0x7e)
}

/// Reads the optional `body` table from the entry, rejecting keys Miso sets or keys that would
/// rely on server-held conversation state. An error names `key.body.<field>`.
fn parse_body(
    table: &toml::Table,
    key: &str,
    endpoint: &Endpoint,
) -> Result<Map<String, Value>, String> {
    let Some(value) = table.get("body") else {
        return Ok(Map::new());
    };
    let path = format!("{key}.body");
    let entries = value
        .as_table()
        .ok_or_else(|| format!("{path}: expected a table"))?;
    let mut body = Map::with_capacity(entries.len());
    for (name, value) in entries {
        let entry_path = format!("{path}.{name}");
        let miso_owned = match endpoint {
            Endpoint::ChatCompletions { .. } => &CHAT_OWNED_BODY_FIELDS[..],
            Endpoint::Responses => &RESPONSES_BODY_FIELDS[..],
        };
        if miso_owned.contains(&name.as_str()) {
            return Err(format!("{entry_path}: Miso sets this field itself"));
        }
        if matches!(endpoint, Endpoint::Responses)
            && RESPONSES_STATEFUL_BODY_FIELDS.contains(&name.as_str())
        {
            return Err(format!(
                "{entry_path}: not allowed on a Responses provider; every Miso call sends the whole conversation without server-held state"
            ));
        }
        let value = serde_json::to_value(value)
            .map_err(|err| format!("{entry_path}: cannot be sent as a JSON body field: {err}"))?;
        body.insert(name.clone(), value);
    }
    Ok(body)
}

/// Reads an optional array of non-empty strings from the entry, error naming `key.field`.
fn parse_string_list(
    table: &toml::Table,
    key: &str,
    field: &str,
) -> Result<Option<Vec<String>>, String> {
    let Some(value) = table.get(field) else {
        return Ok(None);
    };
    let path = format!("{key}.{field}");
    let items = value
        .as_array()
        .ok_or_else(|| format!("{path}: expected an array of strings"))?;
    let mut strings = Vec::with_capacity(items.len());
    for item in items {
        let raw = item
            .as_str()
            .ok_or_else(|| format!("{path}: expected an array of strings"))?;
        if raw.trim().is_empty() {
            return Err(format!("{path}: entries must not be empty"));
        }
        strings.push(raw.to_string());
    }
    Ok(Some(strings))
}

/// Checks the config URL rule: an absolute `https` URL with no query, fragment, username or
/// password. Returns it without a trailing `/`.
fn parse_url(raw: &str, key: &str) -> Result<String, String> {
    let url = url::Url::parse(raw).map_err(|err| format!("{key}: not a valid URL: {err}"))?;
    if url.scheme() != "https" || url.host_str().is_none() {
        return Err(format!("{key}: must be an absolute https URL"));
    }
    if url.query().is_some() {
        return Err(format!("{key}: must not have a query"));
    }
    if url.fragment().is_some() {
        return Err(format!("{key}: must not have a fragment"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(format!("{key}: must not carry a username or password"));
    }
    Ok(url.as_str().trim_end_matches('/').to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_parses_the_config_value() {
        assert_eq!("responses".parse::<Endpoint>(), Ok(Endpoint::Responses));
        assert_eq!(
            "chat_completions".parse::<Endpoint>(),
            Ok(Endpoint::chat_completions())
        );
    }

    #[test]
    fn unknown_endpoint_names_both_supported_values() {
        let err = "messages".parse::<Endpoint>().unwrap_err();
        assert!(err.contains("\"responses\""), "{err}");
        assert!(err.contains("\"chat_completions\""), "{err}");
    }

    #[test]
    fn base_url_has_no_trailing_slash() {
        let definition = ProviderDefinition::built_in(
            "https://gateway.example.com/v1/",
            Endpoint::Responses,
            built_in_default_model("openai/gpt-6.2-sol"),
        );
        assert_eq!(definition.base_url(), "https://gateway.example.com/v1");
    }

    #[test]
    fn provider_id_accepts_any_non_empty_name_without_a_slash() {
        for name in ["acme", "openai_oauth", "gateway.example", "a-b c"] {
            let id = ProviderId::new(name).unwrap();
            assert_eq!(id.as_str(), name);
            assert_eq!(id.to_string(), name);
        }
    }

    #[test]
    fn provider_id_rejects_an_empty_name_or_one_with_a_slash() {
        assert_eq!(ProviderId::new(""), Err(ProviderIdError::Empty));
        assert_eq!(
            ProviderId::new("acme/gateway"),
            Err(ProviderIdError::ContainsSlash("acme/gateway".into()))
        );
    }

    #[test]
    fn provider_id_round_trips_as_a_plain_string() {
        let id = ProviderId::new("acme").unwrap();
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(json, "\"acme\"");
        assert_eq!(serde_json::from_str::<ProviderId>(&json).unwrap(), id);
        assert!(serde_json::from_str::<ProviderId>("\"a/b\"").is_err());
        assert!(serde_json::from_str::<ProviderId>("\"\"").is_err());
    }

    #[test]
    fn a_credential_header_is_parsed_as_a_valid_header_name() {
        let valid: toml::Table = toml::from_str(
            "[cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"responses\"\ncredential = \"CF_TOKEN\"\ncredential_header = \"x-api-key\"\n",
        )
        .unwrap();
        let table = ProviderTable::parse(Some(&valid)).unwrap();
        let definition = table.get(&ProviderId::new("cf").unwrap()).unwrap();
        assert_eq!(
            definition.credential_header(),
            &CredentialHeader::Named("x-api-key".parse().unwrap())
        );

        for bad in ["", "   ", "x api key", "x:api-key", "x/api-key"] {
            let raw: toml::Table = toml::from_str(&format!(
                "[cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"responses\"\ncredential = \"CF_TOKEN\"\ncredential_header = \"{bad}\"\n"
            ))
            .unwrap();
            let err = ProviderTable::parse(Some(&raw)).unwrap_err();
            assert!(
                err.starts_with("providers.cf.credential_header: "),
                "{bad:?}: {err}"
            );
        }
    }

    #[test]
    fn built_in_table_holds_the_openai_and_openrouter_definitions() {
        let table = ProviderTable::built_in();
        let openai = table.get(&ProviderId::new("openai").unwrap()).unwrap();
        assert_eq!(openai.base_url(), "https://api.openai.com/v1");
        assert_eq!(openai.endpoint(), &Endpoint::Responses);
        assert_eq!(
            openai.kind(),
            &ProviderDefinitionKind::BuiltIn {
                default_model: built_in_default_model(OPENAI_DEFAULT_MODEL),
            }
        );
        let openrouter = table.get(&ProviderId::new("openrouter").unwrap()).unwrap();
        assert_eq!(openrouter.base_url(), "https://openrouter.ai/api/v1");
        assert_eq!(openrouter.endpoint(), &Endpoint::Responses);
        assert_eq!(
            openrouter.kind(),
            &ProviderDefinitionKind::BuiltIn {
                default_model: built_in_default_model(OPENROUTER_DEFAULT_MODEL),
            }
        );
        assert!(table.get(&ProviderId::new("acme").unwrap()).is_none());
    }

    #[test]
    fn a_profile_lists_its_mapping_then_its_extra_models_alphabetically() {
        let raw: toml::Table = toml::from_str(
            "[cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"chat_completions\"\ncredential = \"CF_TOKEN\"\nmodels_dev = [\"second\", \"first\"]\nmodels = [\"extra/b\", \"extra/a\"]\n",
        )
        .unwrap();
        let table = ProviderTable::parse(Some(&raw)).unwrap();
        let definition = table.get(&ProviderId::new("cf").unwrap()).unwrap();
        let names = ModelNames::new(BTreeMap::from([
            ("first".into(), vec!["zeta".into(), "alpha".into()]),
            ("second".into(), vec!["beta".into(), "alpha".into()]),
        ]));
        assert_eq!(
            definition.model_names(&names),
            ["alpha", "beta", "zeta", "extra/a", "extra/b"]
        );
    }
}
