use super::protocol::{Tool, ToolDefinition, ToolError, ToolScope};
#[cfg(test)]
use super::read::ReadArguments;
use serde_json::Value;
use std::collections::HashSet;
use std::sync::Arc;

struct RegisteredTool {
    implementation: Arc<dyn Tool>,
    validator: jsonschema::Validator,
}

#[derive(Default, Clone)]
pub struct ToolRegistry {
    entries: Vec<Arc<RegisteredTool>>,
    /// Where `lookup_for_user` searches when this is a Subagent's registry: the parent's tools
    /// for every Session (none root-only), because what the user types is not limited to the
    /// tools the model is offered. The model's own lookup never reads it.
    user: Option<Arc<ToolRegistry>>,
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
            incoming.push(Arc::new(RegisteredTool {
                implementation: tool,
                validator,
            }));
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

    /// Snapshot the parent's eligible entries, optionally narrowing to an allowlist.
    /// Tools scoped `RootOnly` (delegation, interactive questions) are unavailable to
    /// children, even if allowlisted.
    pub fn for_child(&self, mode: &str, allowlist: Option<&[String]>) -> Self {
        Self {
            entries: self
                .entries
                .iter()
                .filter(|entry| {
                    let definition = entry.implementation.definition();
                    definition.eligibility.allows(mode)
                        && definition.scope == ToolScope::AllSessions
                        && allowlist.is_none_or(|names| names.contains(&definition.name))
                })
                .cloned()
                .collect(),
            user: Some(self.user.clone().unwrap_or_else(|| {
                Arc::new(Self {
                    entries: self
                        .entries
                        .iter()
                        .filter(|entry| {
                            entry.implementation.definition().scope == ToolScope::AllSessions
                        })
                        .cloned()
                        .collect(),
                    user: None,
                })
            })),
        }
    }

    pub fn lookup(
        &self,
        name: &str,
        arguments: &Value,
        mode: &str,
    ) -> Result<Arc<dyn Tool>, ToolError> {
        self.find(name, arguments, |definition| {
            definition.eligibility.allows(mode)
        })
    }

    /// A tool the user asked for by name. Eligibility says which tools the model is offered in a
    /// Mode, so it does not apply: the user's request runs in every Mode. A Subagent's registry
    /// looks in its parent's, so a Mode or an Agent Definition that leaves the tool out of the
    /// model's list does not take it from the user.
    pub(crate) fn lookup_for_user(
        &self,
        name: &str,
        arguments: &Value,
    ) -> Result<Arc<dyn Tool>, ToolError> {
        self.user
            .as_deref()
            .unwrap_or(self)
            .find(name, arguments, |_| true)
    }

    fn find(
        &self,
        name: &str,
        arguments: &Value,
        eligible: impl Fn(&ToolDefinition) -> bool,
    ) -> Result<Arc<dyn Tool>, ToolError> {
        let entry = self
            .entries
            .iter()
            .find(|entry| {
                let definition = entry.implementation.definition();
                definition.name == name && eligible(definition)
            })
            .ok_or_else(|| ToolError::failure("unknown_tool", "tool is unknown or ineligible"))?;
        entry
            .validator
            .validate(arguments)
            .map_err(|error| ToolError::failure("invalid_arguments", error.to_string()))?;
        Ok(Arc::clone(&entry.implementation))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToolFailure {
    InvalidArguments,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool::context::ToolContext;
    use crate::tool::protocol::{
        Tool, ToolDefinition as RegisteredDefinition, ToolEligibility, ToolError, ToolOutput,
        ToolScope,
    };
    use serde_json::json;
    use std::sync::Arc;

    #[test]
    fn a_user_lookup_ignores_eligibility_but_still_validates_arguments() {
        let mut registry = ToolRegistry::default();
        registry
            .register(dynamic(
                "plan_hidden",
                json!({"type":"object","required":["value"],"properties":{"value":{"type":"integer"}},"additionalProperties":false}),
            ))
            .unwrap();

        assert!(
            registry
                .lookup("plan_hidden", &json!({"value": 1}), "plan")
                .is_err()
        );
        assert!(
            registry
                .lookup_for_user("plan_hidden", &json!({"value": 1}))
                .is_ok()
        );
        assert!(
            registry
                .lookup_for_user("plan_hidden", &json!({"value": "x"}))
                .is_err()
        );
        assert!(registry.lookup_for_user("missing", &json!({})).is_err());
    }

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
            scope: ToolScope::AllSessions,
        }))
    }

    #[test]
    fn child_registry_intersects_eligibility_and_allowlist_and_removes_delegation() {
        let mut parent = ToolRegistry::default();
        for name in ["read", "subagent", "question"] {
            parent
                .register(Arc::new(DynamicTool(RegisteredDefinition {
                    name: name.into(),
                    description: String::new(),
                    parameters: json!({}),
                    eligibility: ToolEligibility::AllModes,
                    scope: if name == "read" {
                        ToolScope::AllSessions
                    } else {
                        ToolScope::RootOnly
                    },
                })))
                .unwrap();
        }
        parent.register(dynamic("write", json!({}))).unwrap();
        let all = parent.for_child("code", None);
        assert_eq!(
            all.definitions()
                .map(|d| d.name.as_str())
                .collect::<Vec<_>>(),
            ["read", "write"]
        );
        // A definition may still name the tools `subagent` replaced: nothing offers them.
        let allowlist = [
            "read",
            "write",
            "subagent",
            "spawn_agent",
            "stop_agent",
            "question",
            "not_in_parent",
        ]
        .map(String::from);
        let plan = parent.for_child("plan", Some(&allowlist));
        assert_eq!(
            plan.definitions()
                .map(|d| d.name.as_str())
                .collect::<Vec<_>>(),
            ["read"]
        );
        for name in [
            "write",
            "subagent",
            "spawn_agent",
            "stop_agent",
            "question",
            "not_in_parent",
        ] {
            assert!(plan.lookup(name, &json!({}), "code").is_err());
        }
        assert!(plan.lookup("read", &json!({}), "plan").is_ok());
        assert_eq!(parent.for_child("code", Some(&[])).definitions().count(), 0);
        let restricted = parent.for_child("code", Some(&["write".into()]));
        assert_eq!(
            restricted
                .definitions()
                .map(|d| d.name.as_str())
                .collect::<Vec<_>>(),
            ["write"]
        );
        parent.register(dynamic("later", json!({}))).unwrap();
        assert!(all.lookup("later", &json!({}), "code").is_err());
    }

    #[test]
    fn a_child_registry_keeps_the_shell_for_the_user_in_any_mode_and_offers_the_model_no_more() {
        let mut parent = ToolRegistry::default();
        parent.register(dynamic("shell", json!({}))).unwrap();
        parent
            .register(Arc::new(DynamicTool(RegisteredDefinition {
                name: "read".into(),
                description: String::new(),
                parameters: json!({}),
                eligibility: ToolEligibility::AllModes,
                scope: ToolScope::AllSessions,
            })))
            .unwrap();

        let plan = parent.for_child("plan", Some(&["read".into()]));
        let narrowed = parent.for_child("code", Some(&["read".into()]));

        for child in [&plan, &narrowed] {
            assert!(child.lookup_for_user("shell", &json!({})).is_ok());
            assert!(child.lookup("shell", &json!({}), "code").is_err());
            assert_eq!(
                child
                    .definitions()
                    .map(|d| d.name.as_str())
                    .collect::<Vec<_>>(),
                ["read"]
            );
            assert_eq!(child.eligible_definitions("code").count(), 1);
        }
        assert!(plan.lookup("shell", &json!({}), "plan").is_err());
        // Nothing the parent lacks appears for the user either.
        assert!(plan.lookup_for_user("missing", &json!({})).is_err());
    }

    #[test]
    fn child_registry_excludes_by_scope_not_by_name() {
        let mut parent = ToolRegistry::default();
        parent
            .register(Arc::new(DynamicTool(RegisteredDefinition {
                name: "totally_unreserved_name".into(),
                description: String::new(),
                parameters: json!({}),
                eligibility: ToolEligibility::AllModes,
                scope: ToolScope::RootOnly,
            })))
            .unwrap();
        parent.register(dynamic("write", json!({}))).unwrap();
        assert_eq!(
            parent
                .for_child("code", None)
                .definitions()
                .map(|d| d.name.as_str())
                .collect::<Vec<_>>(),
            ["write"]
        );
        assert!(
            parent
                .for_child("code", None)
                .lookup_for_user("totally_unreserved_name", &json!({}))
                .is_err()
        );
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

    #[tokio::test]
    async fn builtin_validation_rejects_schema_and_semantic_boundaries_before_gate() {
        let root = tempfile::tempdir().unwrap();
        let mut registry = ToolRegistry::default();
        registry
            .register_all(
                crate::tool::file_tools(root.path(), &crate::config::ToolLimits::default())
                    .unwrap(),
            )
            .unwrap();
        assert!(
            registry
                .definitions()
                .all(|definition| definition.parameters["additionalProperties"] == false)
        );
        for (name, arguments, code) in [
            ("unknown", json!({}), "unknown_tool"),
            (
                "read",
                json!({"path":"file","unknown":true}),
                "invalid_arguments",
            ),
            (
                "read",
                json!({"path":"file","offset":0}),
                "invalid_arguments",
            ),
            (
                "read",
                json!({"path":"file","limit":2001}),
                "invalid_arguments",
            ),
            ("read", json!({"path":"   "}), "invalid_arguments"),
            ("write", json!({"path":42}), "invalid_arguments"),
            (
                "write",
                json!({"path":"","content":"ok"}),
                "invalid_arguments",
            ),
            (
                "write",
                json!({"path":"file","content":"x".repeat(1_048_577)}),
                "invalid_arguments",
            ),
            ("edit", json!({"path":"file"}), "invalid_arguments"),
            (
                "edit",
                json!({"path":"file","old_string":"same","new_string":"same"}),
                "invalid_arguments",
            ),
            (
                "edit",
                json!({"path":"","old_string":"old","new_string":"new"}),
                "invalid_arguments",
            ),
        ] {
            let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
            let result = match registry.lookup(name, &arguments, "code") {
                Ok(tool) => tool.execute(arguments, context).await,
                Err(error) => Err(error),
            };
            assert!(
                matches!(result, Err(ToolError::Failure { code: actual, .. }) if actual == code),
                "{name}"
            );
            assert!(runtime.requests.try_recv().is_err());
        }
        let arguments: ReadArguments = serde_json::from_value(json!({"path":"file"})).unwrap();
        assert_eq!((arguments.offset, arguments.limit), (1, 2000));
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
