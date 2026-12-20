//! MCP server definitions from the `[mcp.servers.<name>]` tables of `miso.toml`.
//!
//! Parsing is pure and lenient: a wrongly typed `mcp` table, `mcp.servers` table or entry becomes
//! an `McpProblem` and never fails the config load. Values are read from `toml::Value`, never
//! through serde, so no error text quotes what the user wrote. A definition keeps its `${VAR}`
//! text as a `Template`; `McpServer::resolve` expands it from a Client Environment.

use crate::agent::mcp_permissions::ServerName;
use crate::project::ClientEnv;
use http::{HeaderName, HeaderValue};
use std::collections::HashSet;
use std::time::Duration;
use url::Url;

const DEFAULT_STARTUP_TIMEOUT: Duration = Duration::from_millis(10_000);
const DEFAULT_TOOL_TIMEOUT: Duration = Duration::from_millis(300_000);
/// The most characters of a configured or server-supplied text a problem may echo.
pub const MAX_ECHO_CHARS: usize = 64;
const MAX_VARIABLE_NAME_CHARS: usize = 128;

const COMMON_KEYS: [&str; 4] = ["tools", "startup_timeout_ms", "tool_timeout_ms", "enabled"];
const STDIO_KEYS: [&str; 3] = ["command", "args", "env"];
const HTTP_KEYS: [&str; 2] = ["url", "headers"];

/// The servers `miso.toml` defines and what was wrong with the rest.
/// Servers are sorted by name: a TOML table has no order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpConfig {
    pub servers: Vec<McpServer>,
    pub problems: Vec<McpProblem>,
}

/// A label and a reason for a fault that is not a server's own status. The label is a server
/// name, a tool name or a table path, cut to a bounded length; neither field holds a configured
/// value.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct McpProblem {
    pub label: String,
    pub reason: String,
}

impl McpProblem {
    pub(super) fn new(label: &str, reason: impl Into<String>) -> Self {
        Self {
            label: clip(label),
            reason: reason.into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct McpTimeouts {
    /// Covers the handshake and listing tools.
    pub startup: Duration,
    pub tool: Duration,
}

impl Default for McpTimeouts {
    fn default() -> Self {
        Self {
            startup: DEFAULT_STARTUP_TIMEOUT,
            tool: DEFAULT_TOOL_TIMEOUT,
        }
    }
}

/// The file a server is defined in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ServerSource {
    #[default]
    MisoToml,
    McpJson,
}

/// One server as written: its text may still hold `${VAR}` references.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpServer {
    pub name: ServerName,
    pub source: ServerSource,
    pub transport: McpTransport,
    /// The tools to offer; `None` offers every tool.
    pub tools: Option<Vec<String>>,
    pub timeouts: McpTimeouts,
}

/// How a server is reached. `Debug` hides every value, which may be a secret.
#[derive(Clone, PartialEq, Eq)]
pub enum McpTransport {
    Stdio {
        command: Template,
        args: Vec<Template>,
        env: Vec<(Template, Template)>,
    },
    Http {
        url: Template,
        headers: Vec<(Template, Template)>,
    },
}

impl std::fmt::Debug for McpTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Stdio { .. } => f.debug_struct("Stdio").finish_non_exhaustive(),
            Self::Http { .. } => f.debug_struct("Http").finish_non_exhaustive(),
        }
    }
}

/// A server with every `${VAR}` expanded and every value checked: what a connection is made from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedMcpServer {
    pub name: ServerName,
    pub transport: ResolvedTransport,
    pub tools: Option<Vec<String>>,
    pub timeouts: McpTimeouts,
}

/// `Debug` hides every value, which may be a secret.
#[derive(Clone, PartialEq, Eq)]
pub enum ResolvedTransport {
    Stdio {
        command: String,
        args: Vec<String>,
        /// Sorted by the name as written; a later entry that expands to the same name wins.
        env: Vec<(String, String)>,
    },
    Http {
        url: Url,
        headers: Vec<(HeaderName, HeaderValue)>,
    },
}

impl std::fmt::Debug for ResolvedTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Stdio { .. } => f.debug_struct("Stdio").finish_non_exhaustive(),
            Self::Http { .. } => f.debug_struct("Http").finish_non_exhaustive(),
        }
    }
}

/// Reads the `mcp` value of `miso.toml`.
pub fn parse(value: Option<&toml::Value>) -> McpConfig {
    let mut config = McpConfig::default();
    let Some(value) = value else {
        return config;
    };
    let Some(table) = value.as_table() else {
        config
            .problems
            .push(McpProblem::new("mcp", "`mcp` must be a table"));
        return config;
    };
    for key in table.keys().filter(|key| *key != "servers") {
        config.problems.push(McpProblem::new(
            "mcp",
            format!("unknown key `{}` in `mcp`", clip(key)),
        ));
    }
    let Some(servers) = table.get("servers") else {
        return config;
    };
    let Some(servers) = servers.as_table() else {
        config.problems.push(McpProblem::new(
            "mcp.servers",
            "`mcp.servers` must be a table of servers",
        ));
        return config;
    };
    for (name, entry) in servers {
        match parse_server(name, entry, &COMMON_KEYS, ServerSource::MisoToml) {
            Ok(server) => config.servers.push(server),
            Err(reason) => config.problems.push(McpProblem::new(name, reason)),
        }
    }
    config
}

/// The servers of `miso.toml` whose entry says `enabled = false`, valid or not. The definition stays
/// in `McpConfig`; the set in Saved Defaults is the only record that a server is off, and it also
/// keeps the servers that were off whose entry is gone (`SavedDefaults::keeping_off`).
pub(super) fn disabled(value: Option<&toml::Value>) -> HashSet<ServerName> {
    let servers = value
        .and_then(|mcp| mcp.get("servers"))
        .and_then(toml::Value::as_table);
    servers
        .into_iter()
        .flatten()
        .filter(|(_, entry)| entry.get("enabled").and_then(toml::Value::as_bool) == Some(false))
        .filter_map(|(name, _)| ServerName::try_from(name.clone()).ok())
        .collect()
}

/// `common` are the keys a server of either kind may set besides its own.
pub(super) fn parse_server(
    name: &str,
    entry: &toml::Value,
    common: &[&str],
    source: ServerSource,
) -> Result<McpServer, String> {
    let name = ServerName::try_from(name.to_owned()).map_err(|err| err.to_string())?;
    let table = entry.as_table().ok_or("the entry must be a table")?;
    let (kind, own_keys) = match (table.contains_key("command"), table.contains_key("url")) {
        (true, true) => return Err("set `command` or `url`, not both".into()),
        (false, false) => return Err("needs `command` (stdio) or `url` (HTTP)".into()),
        (true, false) => ("stdio", STDIO_KEYS.as_slice()),
        (false, true) => ("HTTP", HTTP_KEYS.as_slice()),
    };
    if let Some(key) = table
        .keys()
        .find(|key| !own_keys.contains(&key.as_str()) && !common.contains(&key.as_str()))
    {
        return Err(format!("unknown key `{}` for a {kind} server", clip(key)));
    }
    if table.get("enabled").is_some_and(|value| !value.is_bool()) {
        return Err("`enabled` must be true or false".into());
    }
    let transport = if kind == "stdio" {
        McpTransport::Stdio {
            command: template(table, "command")?.ok_or("`command` must be a string")?,
            args: templates(table, "args")?,
            env: template_pairs(table, "env")?,
        }
    } else {
        McpTransport::Http {
            url: template(table, "url")?.ok_or("`url` must be a string")?,
            headers: template_pairs(table, "headers")?,
        }
    };
    let tools = match table.get("tools") {
        None => None,
        Some(value) => Some(string_list(value).ok_or("`tools` must be an array of strings")?),
    };
    Ok(McpServer {
        name,
        source,
        transport,
        tools,
        timeouts: McpTimeouts {
            startup: timeout(table, "startup_timeout_ms", DEFAULT_STARTUP_TIMEOUT)?,
            tool: timeout(table, "tool_timeout_ms", DEFAULT_TOOL_TIMEOUT)?,
        },
    })
}

fn template(table: &toml::Table, key: &str) -> Result<Option<Template>, String> {
    let Some(raw) = table.get(key).and_then(toml::Value::as_str) else {
        return Ok(None);
    };
    Template::parse(raw)
        .map(Some)
        .map_err(|err| format!("`{key}` {err}"))
}

fn templates(table: &toml::Table, key: &str) -> Result<Vec<Template>, String> {
    let Some(value) = table.get(key) else {
        return Ok(Vec::new());
    };
    let items = string_list(value).ok_or_else(|| format!("`{key}` must be an array of strings"))?;
    items
        .iter()
        .map(|raw| Template::parse(raw).map_err(|err| format!("`{key}` {err}")))
        .collect()
}

fn template_pairs(table: &toml::Table, key: &str) -> Result<Vec<(Template, Template)>, String> {
    let Some(value) = table.get(key) else {
        return Ok(Vec::new());
    };
    let wrong_type = || format!("`{key}` must be a table of strings");
    let entries = value.as_table().ok_or_else(wrong_type)?;
    entries
        .iter()
        .map(|(name, value)| {
            let value = value.as_str().ok_or_else(wrong_type)?;
            let both = (Template::parse(name), Template::parse(value));
            match both {
                (Ok(name), Ok(value)) => Ok((name, value)),
                (Err(err), _) | (_, Err(err)) => Err(format!("`{key}` {err}")),
            }
        })
        .collect()
}

fn string_list(value: &toml::Value) -> Option<Vec<String>> {
    value
        .as_array()?
        .iter()
        .map(|item| item.as_str().map(str::to_owned))
        .collect()
}

fn timeout(table: &toml::Table, key: &str, default: Duration) -> Result<Duration, String> {
    let Some(value) = table.get(key) else {
        return Ok(default);
    };
    value
        .as_integer()
        .and_then(|ms| u64::try_from(ms).ok())
        .filter(|ms| *ms > 0)
        .map(Duration::from_millis)
        .ok_or_else(|| format!("`{key}` must be a whole number of milliseconds above zero"))
}

/// `text` cut to `MAX_ECHO_CHARS`, with `…` when something was cut.
pub(crate) fn clip(text: &str) -> String {
    let mut chars = text.chars();
    let mut clipped: String = chars.by_ref().take(MAX_ECHO_CHARS).collect();
    if chars.next().is_some() {
        clipped.push('…');
    }
    clipped
}

/// Text with `${VAR}` and `${VAR:-default}` references, parsed once. `Debug` hides it, because
/// literal text may be a secret.
#[derive(Clone, PartialEq, Eq)]
pub struct Template(Vec<Part>);

#[derive(Clone, PartialEq, Eq)]
enum Part {
    Text(String),
    Variable {
        name: String,
        default: Option<String>,
    },
}

impl std::fmt::Debug for Template {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Template(..)")
    }
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
enum TemplateError {
    #[error("has a `${{` with no closing `}}`")]
    Unclosed,
    #[error("has a `${{...}}` whose name is not letters, digits and `_`")]
    BadName,
    #[error("has a `${{` inside a default, which is not supported")]
    NestedDefault,
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
enum ExpandError {
    #[error("variable `{0}` is not set")]
    Missing(String),
    #[error("variable `{0}` is not valid text")]
    NotText(String),
}

impl Template {
    /// The names of the variables the text reads.
    pub(super) fn variables(&self) -> impl Iterator<Item = &str> {
        self.0.iter().filter_map(|part| match part {
            Part::Variable { name, .. } => Some(name.as_str()),
            Part::Text(_) => None,
        })
    }

    /// The text as it was written, `${VAR}` references and defaults included.
    pub(super) fn written(&self) -> String {
        self.0
            .iter()
            .map(|part| match part {
                Part::Text(text) => text.clone(),
                Part::Variable {
                    name,
                    default: None,
                } => format!("${{{name}}}"),
                Part::Variable {
                    name,
                    default: Some(default),
                } => format!("${{{name}:-{default}}}"),
            })
            .collect()
    }

    fn parse(raw: &str) -> Result<Self, TemplateError> {
        let mut parts = Vec::new();
        let mut rest = raw;
        while let Some(start) = rest.find("${") {
            if start > 0 {
                parts.push(Part::Text(rest[..start].to_owned()));
            }
            let after = &rest[start + 2..];
            let end = after.find('}').ok_or(TemplateError::Unclosed)?;
            let (name, default) = match after[..end].split_once(":-") {
                Some((name, default)) => (name, Some(default.to_owned())),
                None => (&after[..end], None),
            };
            if default.as_deref().is_some_and(|d| d.contains("${")) {
                return Err(TemplateError::NestedDefault);
            }
            if !is_variable_name(name) {
                return Err(TemplateError::BadName);
            }
            parts.push(Part::Variable {
                name: name.to_owned(),
                default,
            });
            rest = &after[end + 1..];
        }
        if !rest.is_empty() {
            parts.push(Part::Text(rest.to_owned()));
        }
        Ok(Self(parts))
    }

    /// An unset variable, or an empty one with a default, takes the default.
    fn expand(&self, env: &ClientEnv) -> Result<String, ExpandError> {
        let mut out = String::new();
        for part in &self.0 {
            match part {
                Part::Text(text) => out.push_str(text),
                Part::Variable { name, default } => match (env.get(name), default) {
                    (Some(value), default) if !value.is_empty() || default.is_none() => {
                        out.push_str(
                            value
                                .to_str()
                                .ok_or_else(|| ExpandError::NotText(name.clone()))?,
                        );
                    }
                    (_, Some(default)) => out.push_str(default),
                    (_, None) => return Err(ExpandError::Missing(name.clone())),
                },
            }
        }
        Ok(out)
    }
}

fn is_variable_name(name: &str) -> bool {
    let mut chars = name.chars();
    name.chars().count() <= MAX_VARIABLE_NAME_CHARS
        && chars
            .next()
            .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

impl McpServer {
    /// Expands the definition from `env` and checks the result. The problem names the server and
    /// the key, and quotes no expanded text.
    pub fn resolve(&self, env: &ClientEnv) -> Result<ResolvedMcpServer, McpProblem> {
        let transport = match &self.transport {
            McpTransport::Stdio {
                command,
                args,
                env: vars,
            } => resolve_stdio(command, args, vars, env),
            McpTransport::Http { url, headers } => resolve_http(url, headers, env),
        }
        .map_err(|reason| McpProblem::new(self.name.as_str(), reason))?;
        Ok(ResolvedMcpServer {
            name: self.name.clone(),
            transport,
            tools: self.tools.clone(),
            timeouts: self.timeouts,
        })
    }
}

fn expand(template: &Template, env: &ClientEnv, key: &str) -> Result<String, String> {
    template
        .expand(env)
        .map_err(|err| format!("{err} (used in `{key}`)"))
}

fn expand_pairs(
    pairs: &[(Template, Template)],
    env: &ClientEnv,
    key: &str,
) -> Result<Vec<(String, String)>, String> {
    pairs
        .iter()
        .map(|(name, value)| Ok((expand(name, env, key)?, expand(value, env, key)?)))
        .collect()
}

fn resolve_stdio(
    command: &Template,
    args: &[Template],
    vars: &[(Template, Template)],
    env: &ClientEnv,
) -> Result<ResolvedTransport, String> {
    let command = expand(command, env, "command")?;
    if command.is_empty() || command.contains('\0') {
        return Err("`command` is empty or not valid after expanding variables".into());
    }
    let args = args
        .iter()
        .map(|arg| expand(arg, env, "args"))
        .collect::<Result<Vec<_>, _>>()?;
    if args.iter().any(|arg| arg.contains('\0')) {
        return Err("an `args` entry is not valid after expanding variables".into());
    }
    let vars = expand_pairs(vars, env, "env")?;
    if vars
        .iter()
        .any(|(name, value)| name.is_empty() || name.contains(['=', '\0']) || value.contains('\0'))
    {
        return Err("an `env` entry is not valid after expanding variables".into());
    }
    Ok(ResolvedTransport::Stdio {
        command,
        args,
        env: vars,
    })
}

fn resolve_http(
    url: &Template,
    headers: &[(Template, Template)],
    env: &ClientEnv,
) -> Result<ResolvedTransport, String> {
    let url = Url::parse(&expand(url, env, "url")?)
        .ok()
        .filter(|url| matches!(url.scheme(), "http" | "https") && url.has_host())
        .ok_or("`url` must be an http or https URL after expanding variables")?;
    let headers = expand_pairs(headers, env, "headers")?
        .into_iter()
        .map(|(name, value)| {
            let name = HeaderName::from_bytes(name.as_bytes())
                .map_err(|_| "a `headers` name is not a valid header name")?;
            let mut value = HeaderValue::from_str(&value)
                .map_err(|_| "a `headers` value is not a valid header value")?;
            value.set_sensitive(true);
            Ok((name, value))
        })
        .collect::<Result<Vec<_>, &str>>()?;
    Ok(ResolvedTransport::Http { url, headers })
}
