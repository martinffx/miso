//! MCP permissions: the name of an MCP server, parsed once.

use std::fmt;

use serde::{Deserialize, Serialize};

/// Longest accepted server name, in characters.
pub(crate) const MAX_SERVER_NAME_CHARS: usize = 32;

/// Why a server name was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ServerNameError {
    #[error("MCP server name is empty")]
    Empty,
    #[error("MCP server name is over {MAX_SERVER_NAME_CHARS} characters")]
    TooLong,
    #[error("MCP server name may only use letters, digits, `_` and `-`")]
    BadCharacter,
    #[error("MCP server name may not contain `__`")]
    DoubleUnderscore,
}

/// The name of an MCP server: 1 to 32 characters of `[A-Za-z0-9_-]`, without `__`, because `__`
/// separates the server from the tool in a tool name. Built only through `TryFrom<String>`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ServerName(String);

impl ServerName {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for ServerName {
    type Error = ServerNameError;

    fn try_from(raw: String) -> Result<Self, Self::Error> {
        if raw.is_empty() {
            return Err(ServerNameError::Empty);
        }
        if !raw
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return Err(ServerNameError::BadCharacter);
        }
        if raw.len() > MAX_SERVER_NAME_CHARS {
            return Err(ServerNameError::TooLong);
        }
        if raw.contains("__") {
            return Err(ServerNameError::DoubleUnderscore);
        }
        Ok(Self(raw))
    }
}

impl From<ServerName> for String {
    fn from(name: ServerName) -> Self {
        name.0
    }
}

impl fmt::Display for ServerName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(raw: &str) -> Result<ServerName, ServerNameError> {
        ServerName::try_from(raw.to_owned())
    }

    #[test]
    fn accepts_letters_digits_underscore_and_hyphen() {
        for ok in ["context7", "my-server", "a_b", "A", &"x".repeat(32)] {
            assert_eq!(parse(ok).unwrap().as_str(), ok);
        }
    }

    #[test]
    fn rejects_the_undocumented_forms() {
        assert_eq!(parse(""), Err(ServerNameError::Empty));
        assert_eq!(parse(&"x".repeat(33)), Err(ServerNameError::TooLong));
        assert_eq!(parse("a__b"), Err(ServerNameError::DoubleUnderscore));
        assert_eq!(parse("a___b"), Err(ServerNameError::DoubleUnderscore));
        for bad in ["a b", "a/b", "a*", "a.b", "é"] {
            assert_eq!(parse(bad), Err(ServerNameError::BadCharacter), "{bad}");
        }
    }

    #[test]
    fn deserializing_applies_the_same_rules() {
        assert!(serde_json::from_str::<ServerName>("\"docs\"").is_ok());
        assert!(serde_json::from_str::<ServerName>("\"a__b\"").is_err());
    }
}
