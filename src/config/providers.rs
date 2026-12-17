//! Provider definitions: where a Provider Profile sends requests and over which Endpoint.

use std::str::FromStr;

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
}
