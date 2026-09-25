use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const MAX_READ_LINES: u64 = 2_000;
const MAX_WRITE_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToolEffect {
    Read,
    Mutation,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ToolDefinition {
    name: &'static str,
    description: &'static str,
    parameters: Value,
}

impl ToolDefinition {
    pub(crate) fn name(&self) -> &'static str {
        self.name
    }

    pub(crate) fn description(&self) -> &'static str {
        self.description
    }

    pub(crate) fn parameters(&self) -> &Value {
        &self.parameters
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ToolArguments {
    Read(ReadArguments),
    Write(WriteArguments),
    Edit(EditArguments),
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) struct ReadArguments {
    pub(crate) path: String,
    #[serde(default = "default_offset")]
    pub(crate) offset: u64,
    #[serde(default = "default_limit")]
    pub(crate) limit: u64,
}

impl ReadArguments {
    pub(crate) fn new(path: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            offset: default_offset(),
            limit: default_limit(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct WriteArguments {
    pub(crate) path: String,
    pub(crate) content: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct EditArguments {
    pub(crate) path: String,
    pub(crate) old_string: String,
    pub(crate) new_string: String,
    #[serde(default)]
    pub(crate) replace_all: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToolFailure {
    InvalidArguments,
    UnknownTool,
    OutsideWorkspace,
    NotFound,
    NotAFile,
    InvalidUtf8,
    TooLarge,
    NoMatch,
    AmbiguousMatch,
    StaleFile,
    Io,
    Cancelled,
}

impl ToolFailure {
    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::InvalidArguments => "invalid_arguments",
            Self::UnknownTool => "unknown_tool",
            Self::OutsideWorkspace => "outside_workspace",
            Self::NotFound => "not_found",
            Self::NotAFile => "not_a_file",
            Self::InvalidUtf8 => "invalid_utf8",
            Self::TooLarge => "too_large",
            Self::NoMatch => "no_match",
            Self::AmbiguousMatch => "ambiguous_match",
            Self::StaleFile => "stale_file",
            Self::Io => "io",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(thiserror::Error, Debug)]
#[error("invalid {tool} schema: {message}")]
pub(crate) struct ToolCatalogError {
    tool: &'static str,
    message: String,
}

pub(crate) struct ToolCatalog {
    definitions: Vec<ToolDefinition>,
    validators: Vec<jsonschema::Validator>,
}

impl ToolCatalog {
    pub(crate) fn new() -> Result<Self, ToolCatalogError> {
        let definitions = vec![
            ToolDefinition {
                name: "read",
                description: "Read a bounded range of UTF-8 text from a workspace file.",
                parameters: json!({
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {
                        "path": { "type": "string", "minLength": 1 },
                        "offset": { "type": "integer", "minimum": 1 },
                        "limit": { "type": "integer", "minimum": 1, "maximum": MAX_READ_LINES }
                    },
                    "required": ["path"]
                }),
            },
            ToolDefinition {
                name: "write",
                description: "Create or replace a UTF-8 text file in the workspace.",
                parameters: json!({
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {
                        "path": { "type": "string", "minLength": 1 },
                        "content": { "type": "string" }
                    },
                    "required": ["path", "content"]
                }),
            },
            ToolDefinition {
                name: "edit",
                description: "Replace exact text in a UTF-8 workspace file.",
                parameters: json!({
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {
                        "path": { "type": "string", "minLength": 1 },
                        "old_string": { "type": "string", "minLength": 1 },
                        "new_string": { "type": "string" },
                        "replace_all": { "type": "boolean" }
                    },
                    "required": ["path", "old_string", "new_string"]
                }),
            },
        ];
        let validators = definitions
            .iter()
            .map(|definition| {
                jsonschema::validator_for(definition.parameters()).map_err(|err| ToolCatalogError {
                    tool: definition.name(),
                    message: err.to_string(),
                })
            })
            .collect::<Result<Vec<_>, _>>()?;

        Ok(Self {
            definitions,
            validators,
        })
    }

    pub(crate) fn definitions(&self) -> &[ToolDefinition] {
        &self.definitions
    }

    pub(crate) fn validate(
        &self,
        name: &str,
        arguments: &Value,
    ) -> Result<ToolArguments, ToolFailure> {
        let index = self
            .definitions
            .iter()
            .position(|definition| definition.name == name)
            .ok_or(ToolFailure::UnknownTool)?;
        self.validators[index]
            .validate(arguments)
            .map_err(|_| ToolFailure::InvalidArguments)?;

        let arguments = match name {
            "read" => ToolArguments::Read(
                serde_json::from_value(arguments.clone())
                    .map_err(|_| ToolFailure::InvalidArguments)?,
            ),
            "write" => ToolArguments::Write(
                serde_json::from_value(arguments.clone())
                    .map_err(|_| ToolFailure::InvalidArguments)?,
            ),
            "edit" => ToolArguments::Edit(
                serde_json::from_value(arguments.clone())
                    .map_err(|_| ToolFailure::InvalidArguments)?,
            ),
            _ => unreachable!("catalog definitions and decoders must remain aligned"),
        };
        validate_semantics(&arguments)?;
        Ok(arguments)
    }
}

fn default_offset() -> u64 {
    1
}

fn default_limit() -> u64 {
    MAX_READ_LINES
}

fn validate_semantics(arguments: &ToolArguments) -> Result<(), ToolFailure> {
    match arguments {
        ToolArguments::Read(arguments) if arguments.path.trim().is_empty() => {
            Err(ToolFailure::InvalidArguments)
        }
        ToolArguments::Write(arguments)
            if arguments.path.trim().is_empty() || arguments.content.len() > MAX_WRITE_BYTES =>
        {
            Err(ToolFailure::InvalidArguments)
        }
        ToolArguments::Edit(arguments)
            if arguments.path.trim().is_empty()
                || arguments.old_string.is_empty()
                || arguments.old_string == arguments.new_string =>
        {
            Err(ToolFailure::InvalidArguments)
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn definitions_are_stably_ordered_and_closed() {
        let catalog = ToolCatalog::new().unwrap();
        let definitions = catalog.definitions();

        assert_eq!(
            definitions
                .iter()
                .map(|definition| definition.name())
                .collect::<Vec<_>>(),
            ["read", "write", "edit"]
        );
        assert!(
            definitions.iter().all(|definition| {
                definition.parameters()["additionalProperties"] == json!(false)
            })
        );
    }

    #[test]
    fn validation_rejects_schema_and_semantic_errors() {
        let catalog = ToolCatalog::new().unwrap();

        assert_eq!(
            catalog.validate("read", &json!({"path": "src/lib.rs", "unknown": true})),
            Err(ToolFailure::InvalidArguments)
        );
        assert_eq!(
            catalog.validate("write", &json!({"path": "", "content": "ok"})),
            Err(ToolFailure::InvalidArguments)
        );
        assert_eq!(
            catalog.validate(
                "edit",
                &json!({"path": "src/lib.rs", "old_string": "same", "new_string": "same"})
            ),
            Err(ToolFailure::InvalidArguments)
        );
    }

    #[test]
    fn validation_rejects_invalid_schema_boundaries() {
        let catalog = ToolCatalog::new().unwrap();

        assert_eq!(
            catalog.validate("unknown", &json!({})),
            Err(ToolFailure::UnknownTool)
        );
        assert_eq!(
            catalog.validate("read", &json!({"path": "src/lib.rs", "offset": 0})),
            Err(ToolFailure::InvalidArguments)
        );
        assert_eq!(
            catalog.validate("read", &json!({"path": "src/lib.rs", "limit": 2001})),
            Err(ToolFailure::InvalidArguments)
        );
        assert_eq!(
            catalog.validate("write", &json!({"path": 42})),
            Err(ToolFailure::InvalidArguments)
        );
        assert_eq!(
            catalog.validate("edit", &json!({"path": "src/lib.rs"})),
            Err(ToolFailure::InvalidArguments)
        );
    }

    #[test]
    fn validation_applies_defaults_and_byte_limits() {
        let catalog = ToolCatalog::new().unwrap();

        assert_eq!(
            catalog.validate("read", &json!({"path": "src/lib.rs"})),
            Ok(ToolArguments::Read(ReadArguments {
                path: "src/lib.rs".to_string(),
                offset: 1,
                limit: 2_000,
            }))
        );
        assert_eq!(
            catalog.validate("read", &json!({"path": "   "})),
            Err(ToolFailure::InvalidArguments)
        );
        assert_eq!(
            catalog.validate(
                "write",
                &json!({"path": "src/generated.rs", "content": "x".repeat(1_048_577)})
            ),
            Err(ToolFailure::InvalidArguments)
        );
        assert_eq!(
            catalog.validate(
                "edit",
                &json!({"path": "", "old_string": "old", "new_string": "new"})
            ),
            Err(ToolFailure::InvalidArguments)
        );
    }

    #[test]
    fn bounded_read_arguments_serialize_with_explicit_defaults() {
        let arguments = ReadArguments::new("src/lib.rs");

        assert_eq!(
            serde_json::to_string(&arguments).unwrap(),
            r#"{"path":"src/lib.rs","offset":1,"limit":2000}"#
        );
    }
}
