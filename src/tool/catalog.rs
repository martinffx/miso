use super::protocol::{Tool, ToolDefinition, ToolEligibility, ToolError};
use super::read::ReadArguments;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::Arc;

struct RegisteredTool {
    implementation: Arc<dyn Tool>,
    validator: jsonschema::Validator,
}

#[derive(Default)]
pub struct ToolRegistry {
    entries: Vec<RegisteredTool>,
}

#[derive(Debug, thiserror::Error)]
pub enum ToolRegistryError {
    #[error("duplicate tool name: {0}")]
    DuplicateName(String),
    #[error("invalid {tool} schema: {message}")]
    InvalidSchema { tool: String, message: String },
}

impl ToolRegistry {
    pub fn register(&mut self, tool: Arc<dyn Tool>) -> Result<(), ToolRegistryError> {
        self.register_all([tool])
    }

    pub fn register_all(
        &mut self,
        tools: impl IntoIterator<Item = Arc<dyn Tool>>,
    ) -> Result<(), ToolRegistryError> {
        let mut names = self
            .definitions()
            .map(|definition| definition.name.clone())
            .collect::<HashSet<_>>();
        let mut incoming = Vec::new();
        for tool in tools {
            let definition = tool.definition();
            if !names.insert(definition.name.clone()) {
                return Err(ToolRegistryError::DuplicateName(definition.name.clone()));
            }
            let validator = jsonschema::validator_for(&definition.parameters).map_err(|error| {
                ToolRegistryError::InvalidSchema {
                    tool: definition.name.clone(),
                    message: error.to_string(),
                }
            })?;
            incoming.push(RegisteredTool {
                implementation: tool,
                validator,
            });
        }
        self.entries.extend(incoming);
        Ok(())
    }

    pub fn definitions(&self) -> impl Iterator<Item = &ToolDefinition> {
        self.entries
            .iter()
            .map(|entry| entry.implementation.definition())
    }

    pub fn eligible_definitions<'a>(
        &'a self,
        mode: &'a str,
    ) -> impl Iterator<Item = &'a ToolDefinition> {
        self.definitions()
            .filter(move |definition| definition.eligibility.allows(mode))
    }

    pub fn lookup(
        &self,
        name: &str,
        arguments: &Value,
        mode: &str,
    ) -> Result<Arc<dyn Tool>, ToolError> {
        let entry = self
            .entries
            .iter()
            .find(|entry| {
                let definition = entry.implementation.definition();
                definition.name == name && definition.eligibility.allows(mode)
            })
            .ok_or_else(|| ToolError::failure("unknown_tool", "tool is unknown or ineligible"))?;
        entry
            .validator
            .validate(arguments)
            .map_err(|error| ToolError::failure("invalid_arguments", error.to_string()))?;
        Ok(Arc::clone(&entry.implementation))
    }
}

const MAX_WRITE_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToolEffect {
    Read,
    Mutation,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ToolArguments {
    Read(ReadArguments),
    Write(WriteArguments),
    Edit(EditArguments),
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
    tool: String,
    message: String,
}

pub(crate) struct ToolCatalog {
    definitions: Vec<ToolDefinition>,
    validators: Vec<jsonschema::Validator>,
}

impl ToolCatalog {
    pub(crate) fn new() -> Result<Self, ToolCatalogError> {
        let definitions = vec![
            super::read::read_definition(),
            ToolDefinition {
                name: "write".into(),
                description: "Create or replace a UTF-8 text file in the workspace.".into(),
                eligibility: ToolEligibility::NonPlanModes,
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
                name: "edit".into(),
                description: "Replace exact text in a UTF-8 workspace file.".into(),
                eligibility: ToolEligibility::NonPlanModes,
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
                    tool: definition.name().to_owned(),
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
    use crate::tool::context::ToolContext;
    use crate::tool::protocol::{
        Tool, ToolDefinition as RegisteredDefinition, ToolEligibility, ToolError, ToolOutput,
    };
    use serde_json::json;
    use std::sync::Arc;

    struct DynamicTool(RegisteredDefinition);

    #[async_trait::async_trait]
    impl Tool for DynamicTool {
        fn definition(&self) -> &RegisteredDefinition {
            &self.0
        }

        async fn execute(
            &self,
            arguments: Value,
            mut context: ToolContext,
        ) -> Result<ToolOutput, ToolError> {
            context
                .permission(crate::tool::context::GateRequest::new(arguments.clone()))
                .await?;
            Ok(arguments.to_string().into())
        }
    }

    fn dynamic(name: &str, schema: Value) -> Arc<dyn Tool> {
        Arc::new(DynamicTool(RegisteredDefinition {
            name: name.into(),
            description: "runtime-defined".into(),
            parameters: schema,
            eligibility: ToolEligibility::NonPlanModes,
        }))
    }

    #[test]
    fn registry_registration_is_ordered_and_atomic() {
        let mut registry = ToolRegistry::default();
        registry
            .register(dynamic("first", json!({"type": "object"})))
            .unwrap();
        registry
            .register_all(vec![
                dynamic("second", json!({})),
                dynamic("third", json!({})),
            ])
            .unwrap();
        for group in [
            vec![dynamic("fourth", json!({})), dynamic("first", json!({}))],
            vec![dynamic("fourth", json!({})), dynamic("fourth", json!({}))],
            vec![
                dynamic("fourth", json!({})),
                dynamic("invalid", json!({"type": "not-a-type"})),
            ],
        ] {
            assert!(registry.register_all(group).is_err());
            assert_eq!(
                registry
                    .definitions()
                    .map(|d| d.name.as_str())
                    .collect::<Vec<_>>(),
                ["first", "second", "third"]
            );
        }
    }

    #[tokio::test]
    async fn runtime_defined_tool_is_validated_filtered_and_executed() {
        let name = format!("runtime_{}", 42);
        let mut registry = ToolRegistry::default();
        registry.register(dynamic(&name, json!({"type": "object", "properties": {"value": {"type": "integer"}}, "required": ["value"], "additionalProperties": false}))).unwrap();
        assert_eq!(registry.eligible_definitions("plan").count(), 0);
        assert_eq!(registry.eligible_definitions("custom").count(), 1);
        assert!(
            registry
                .lookup(&name, &json!({"value": "wrong"}), "code")
                .is_err()
        );
        assert!(
            registry
                .lookup(&name, &json!({"value": 5}), "plan")
                .is_err()
        );
        assert!(registry.lookup("missing", &json!({}), "code").is_err());
        let arguments = json!({"value": 5});
        let tool = registry.lookup(&name, &arguments, "code").unwrap();
        assert_eq!(tool.definition(), registry.definitions().next().unwrap());
        let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
        let task = tokio::spawn(async move { tool.execute(arguments, context).await });
        runtime
            .requests
            .recv()
            .await
            .unwrap()
            .decision
            .send(Ok(()))
            .unwrap();
        assert_eq!(task.await.unwrap().unwrap().text, r#"{"value":5}"#);
    }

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
