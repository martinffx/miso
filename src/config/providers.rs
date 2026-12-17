//! Provider definitions: where a Provider Profile sends requests and over which Endpoint.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::ProviderKind;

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

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ProviderId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for ProviderId {
    type Err = ProviderIdError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::new(raw)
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
        Self::new(&raw).map_err(serde::de::Error::custom)
    }
}

/// Bridge until `ModelId` holds a `ProviderId`: every built-in provider name is a valid id.
impl From<ProviderKind> for ProviderId {
    fn from(kind: ProviderKind) -> Self {
        Self(kind.as_str().into())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProviderIdError {
    #[error("provider name must not be empty")]
    Empty,
    #[error("provider name '{0}' must not contain '/'")]
    ContainsSlash(String),
}

/// The provider API family used for model interaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Endpoint {
    /// The `responses` API family.
    Responses,
    /// The `chat/completions` API family.
    ChatCompletions,
}

impl FromStr for Endpoint {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw {
            "responses" => Ok(Self::Responses),
            "chat_completions" => Ok(Self::ChatCompletions),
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
    /// The raw token in the named header.
    Named(String),
}

/// A Provider Profile's base URL, Endpoint and credential placement, parsed once at config load.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderDefinition {
    base_url: String,
    endpoint: Endpoint,
    credential_header: CredentialHeader,
}

impl ProviderDefinition {
    /// A definition that sends its credential as `Authorization: Bearer <token>`.
    pub fn new(base_url: impl Into<String>, endpoint: Endpoint) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            endpoint,
            credential_header: CredentialHeader::Bearer,
        }
    }

    pub fn with_credential_header(mut self, credential_header: CredentialHeader) -> Self {
        self.credential_header = credential_header;
        self
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn endpoint(&self) -> Endpoint {
        self.endpoint
    }

    pub fn credential_header(&self) -> &CredentialHeader {
        &self.credential_header
    }
}

/// The Provider Profiles this build knows: the built-in `openai` and `openrouter` definitions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderTable {
    definitions: BTreeMap<ProviderId, ProviderDefinition>,
}

impl ProviderTable {
    /// The table holding only the two built-in Provider Profiles.
    pub fn built_in() -> Self {
        let definitions = BTreeMap::from([
            (
                ProviderId("openai".into()),
                ProviderDefinition::new("https://api.openai.com/v1", Endpoint::Responses),
            ),
            (
                ProviderId("openrouter".into()),
                ProviderDefinition::new("https://openrouter.ai/api/v1", Endpoint::Responses),
            ),
        ]);
        Self { definitions }
    }

    pub fn get(&self, provider: &ProviderId) -> Option<&ProviderDefinition> {
        self.definitions.get(provider)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_parses_the_config_value() {
        assert_eq!("responses".parse::<Endpoint>(), Ok(Endpoint::Responses));
        assert_eq!(
            "chat_completions".parse::<Endpoint>(),
            Ok(Endpoint::ChatCompletions)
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
        let definition =
            ProviderDefinition::new("https://gateway.example.com/v1/", Endpoint::Responses);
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
    fn built_in_table_holds_the_openai_and_openrouter_definitions() {
        let table = ProviderTable::built_in();
        let openai = table.get(&ProviderId::new("openai").unwrap()).unwrap();
        assert_eq!(openai.base_url(), "https://api.openai.com/v1");
        assert_eq!(openai.endpoint(), Endpoint::Responses);
        let openrouter = table.get(&ProviderId::new("openrouter").unwrap()).unwrap();
        assert_eq!(openrouter.base_url(), "https://openrouter.ai/api/v1");
        assert_eq!(openrouter.endpoint(), Endpoint::Responses);
        assert!(table.get(&ProviderId::new("acme").unwrap()).is_none());
    }
}
