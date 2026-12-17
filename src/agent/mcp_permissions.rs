//! MCP permissions: the name of an MCP server and the MCP Rules that allow its tools, parsed once.

use std::fmt;

use serde::{Deserialize, Serialize};

use super::shell_permissions::{MAX_PERMISSION_RULE_BYTES, RuleSet};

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

/// Why an MCP Rule was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum McpRuleError {
    #[error("MCP rule is {len} bytes, over the {MAX_PERMISSION_RULE_BYTES}-byte limit")]
    TooLong { len: usize },
    #[error("MCP rule must be `server/tool` or `server/*`")]
    MissingSlash,
    #[error("MCP rule names no tool")]
    EmptyTool,
    #[error("MCP rule may use `*` only alone, as `server/*`")]
    MisplacedStar,
    #[error(transparent)]
    Server(#[from] ServerNameError),
}

/// Which tools of a server a rule covers.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum RuleTool {
    Any,
    Named(String),
}

/// An MCP Rule: `server/tool` allows one tool, `server/*` every tool of the server. Split at the
/// first slash, so a tool name may contain one. Built only through `TryFrom<String>`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct McpRule {
    server: ServerName,
    tool: RuleTool,
}

impl TryFrom<String> for McpRule {
    type Error = McpRuleError;

    fn try_from(raw: String) -> Result<Self, Self::Error> {
        if raw.len() > MAX_PERMISSION_RULE_BYTES {
            return Err(McpRuleError::TooLong { len: raw.len() });
        }
        let (server, tool) = raw.split_once('/').ok_or(McpRuleError::MissingSlash)?;
        let server = ServerName::try_from(server.to_owned())?;
        let tool = match tool {
            "" => return Err(McpRuleError::EmptyTool),
            "*" => RuleTool::Any,
            named if named.contains('*') => return Err(McpRuleError::MisplacedStar),
            named => RuleTool::Named(named.to_owned()),
        };
        Ok(Self { server, tool })
    }
}

impl fmt::Display for McpRule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.tool {
            RuleTool::Any => write!(f, "{}/*", self.server),
            RuleTool::Named(tool) => write!(f, "{}/{tool}", self.server),
        }
    }
}

impl From<McpRule> for String {
    fn from(rule: McpRule) -> Self {
        rule.to_string()
    }
}

impl McpRule {
    /// The rule that allows exactly `tool` of `server`, as "always allow" stores it. `None` when
    /// the name holds a `*`, is empty or is too long.
    pub fn exact(server: &ServerName, tool: &str) -> Option<Self> {
        Self::try_from(format!("{server}/{tool}"))
            .ok()
            .filter(|rule| rule.tool == RuleTool::Named(tool.to_owned()))
    }

    /// True when the rule covers `tool` of `server`. `tool` is the name the server uses.
    pub fn matches(&self, server: &ServerName, tool: &str) -> bool {
        self.server == *server
            && match &self.tool {
                RuleTool::Any => true,
                RuleTool::Named(named) => named == tool,
            }
    }
}

/// The MCP Rules of one source: bounded and without duplicates, like the shell ones.
pub type McpRules = RuleSet<McpRule>;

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

    fn rule(raw: &str) -> McpRule {
        McpRule::try_from(raw.to_owned()).unwrap()
    }

    fn server(raw: &str) -> ServerName {
        parse(raw).unwrap()
    }

    #[test]
    fn a_rule_splits_at_the_first_slash_so_a_tool_name_may_contain_one() {
        let nested = rule("docs/folder/search");
        assert!(nested.matches(&server("docs"), "folder/search"));
        assert!(!nested.matches(&server("docs"), "search"));
        assert_eq!(nested.to_string(), "docs/folder/search");
    }

    #[test]
    fn a_rule_matches_one_tool_or_every_tool_of_one_server() {
        let one = rule("github/get_issue");
        assert!(one.matches(&server("github"), "get_issue"));
        assert!(!one.matches(&server("github"), "get_issue2"));
        assert!(!one.matches(&server("other"), "get_issue"));

        let any = rule("context7/*");
        assert!(any.matches(&server("context7"), "query-docs"));
        assert!(any.matches(&server("context7"), "a/b"));
        assert!(!any.matches(&server("context7x"), "query-docs"));
    }

    #[test]
    fn an_exact_rule_names_one_tool_and_never_a_wildcard() {
        let docs = server("docs");
        let exact = McpRule::exact(&docs, "search").unwrap();
        assert!(exact.matches(&docs, "search"));
        assert!(!exact.matches(&docs, "fetch"));
        assert_eq!(exact.to_string(), "docs/search");
        // A tool name may hold a slash; the rule still reads back as that one tool.
        assert_eq!(
            McpRule::exact(&docs, "a/b").unwrap().to_string(),
            "docs/a/b"
        );
        // Written down, `docs/*` would allow every tool of the server.
        assert_eq!(McpRule::exact(&docs, "*"), None);
        assert_eq!(McpRule::exact(&docs, "get_*"), None);
        assert_eq!(McpRule::exact(&docs, ""), None);
        assert_eq!(McpRule::exact(&docs, &"t".repeat(600)), None);
    }

    #[test]
    fn a_rule_displays_as_it_was_written_and_round_trips_through_serde() {
        for text in ["a/b", "a/*", "a/b/c", "my-server/get.issue"] {
            assert_eq!(rule(text).to_string(), text);
            let json = serde_json::to_string(&rule(text)).unwrap();
            assert_eq!(serde_json::from_str::<McpRule>(&json).unwrap(), rule(text));
        }
    }

    #[test]
    fn a_rule_refuses_what_is_not_server_slash_tool() {
        let err = |raw: &str| McpRule::try_from(raw.to_owned()).unwrap_err();
        assert_eq!(err("docs"), McpRuleError::MissingSlash);
        assert_eq!(err("docs/"), McpRuleError::EmptyTool);
        assert_eq!(err("github/get_*"), McpRuleError::MisplacedStar);
        assert_eq!(err("/tool"), McpRuleError::Server(ServerNameError::Empty));
        assert_eq!(
            err("a__b/tool"),
            McpRuleError::Server(ServerNameError::DoubleUnderscore)
        );
        assert_eq!(
            err("*/tool"),
            McpRuleError::Server(ServerNameError::BadCharacter)
        );
        assert!(matches!(
            err(&format!("a/{}", "t".repeat(600))),
            McpRuleError::TooLong { .. }
        ));
    }

    #[test]
    fn a_rule_set_drops_what_no_longer_parses_and_keeps_the_rest_once() {
        let rules: McpRules = serde_json::from_str(r#"["a/b", "bad", "a/b", "c/*"]"#).unwrap();
        let texts: Vec<String> = rules.iter().map(ToString::to_string).collect();
        assert_eq!(texts, ["a/b", "c/*"]);
    }
}
