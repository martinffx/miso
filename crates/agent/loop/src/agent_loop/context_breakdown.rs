//! Estimate the projected items once. A stream may report usage several times,
//! each time with a different token budget for the same projection.

use miso_core::config::ModelId;
use miso_core::instructions::InstructionSet;
use miso_core::projection::{PromptProjection, PromptTurn};
use miso_core::tool::protocol::ToolAttribution;
use miso_core::types::{CallUsage, ContextBreakdown, ContextItem, ContextKind, MessageKind};
use miso_tools::ToolRegistry;

pub(super) struct ContextEstimate(Vec<ContextItem>);

impl ContextEstimate {
    pub(super) fn measure(
        prompt: &PromptProjection,
        instructions: &InstructionSet,
        registry: &ToolRegistry,
        mode: &str,
    ) -> Self {
        let mut items = Self(Vec::new());
        let mut system = prompt.system_context().rendered().len();
        for file in instructions.files() {
            let bytes = file.rendered().len();
            system -= bytes;
            let path = file.path_label();
            let label = if std::path::Path::new(path).is_absolute()
                || path.contains("://")
                || path.contains(char::is_control)
            {
                "AGENTS.md"
            } else {
                path
            };
            items.add(
                ContextKind::Instruction(format!("{} · {label}", file.scope().label())),
                bytes,
            );
        }
        items.0.insert(
            0,
            ContextItem {
                kind: ContextKind::SystemPrompt,
                tokens: system.div_ceil(4) as u64,
            },
        );
        for (def, tool) in prompt
            .tool_definitions()
            .iter()
            .zip(registry.eligible_tools(mode))
        {
            debug_assert_eq!(def.name, tool.definition().name);
            let mut bytes =
                def.name.len() + def.description.len() + def.parameters.to_string().len();
            let kind = match tool.attribution() {
                ToolAttribution::Builtin => ContextKind::Builtin(def.name.clone()),
                ToolAttribution::Mcp { server, tool } => ContextKind::Mcp {
                    server: server.into(),
                    tool,
                },
                ToolAttribution::Agents(agents) => {
                    for agent in agents {
                        bytes -= agent.bytes;
                        items.add(ContextKind::Agent(agent.name.clone()), agent.bytes);
                    }
                    ContextKind::Builtin(def.name.clone())
                }
                ToolAttribution::Skills(skills) => {
                    for skill in skills {
                        bytes -= skill.bytes;
                        items.add(
                            ContextKind::Skill {
                                name: skill.name.clone(),
                                source: skill.source.clone(),
                            },
                            skill.bytes,
                        );
                    }
                    ContextKind::Builtin(def.name.clone())
                }
            };
            items.add(kind, bytes);
        }
        for turn in prompt.turns() {
            let (kind, bytes) = message(turn);
            items.add(ContextKind::Message(kind), bytes);
        }
        if let Some(text) = prompt.runtime_checklist_message() {
            items.add(ContextKind::Message(MessageKind::Checklist), text.len());
        }
        items
    }

    fn add(&mut self, kind: ContextKind, bytes: usize) {
        self.0.push(ContextItem {
            kind,
            tokens: bytes.div_ceil(4) as u64,
        });
    }

    pub(super) fn report(&self, model: &ModelId, usage: CallUsage) -> ContextBreakdown {
        let mut items = self.0.clone();
        let fill = usage.context;
        if fill.used > usage.tokens.input {
            items.push(ContextItem {
                kind: ContextKind::Message(MessageKind::Output),
                tokens: fill.used - usage.tokens.input,
            });
        }
        let total: u128 = items.iter().map(|item| u128::from(item.tokens)).sum();
        let used = u128::from(fill.used);
        if total < used {
            items.push(ContextItem {
                kind: ContextKind::Other,
                tokens: (used - total) as u64,
            });
        } else if total > used {
            // Largest remainders win the leftover tokens. A stable sort breaks
            // ties in the order the items were projected.
            let mut remaining = fill.used;
            let mut fractions = Vec::with_capacity(items.len());
            for (index, item) in items.iter_mut().enumerate() {
                let numerator = u128::from(item.tokens) * used;
                item.tokens = (numerator / total) as u64;
                remaining -= item.tokens;
                fractions.push((index, numerator % total));
            }
            fractions.sort_by_key(|(_, fraction)| std::cmp::Reverse(*fraction));
            for (index, _) in fractions.into_iter().take(remaining as usize) {
                items[index].tokens += 1;
            }
        }
        ContextBreakdown {
            model: model.clone(),
            fill,
            items,
        }
    }
}

fn message(turn: &PromptTurn) -> (MessageKind, usize) {
    match turn {
        PromptTurn::User { content } => (MessageKind::User, content.len()),
        PromptTurn::Assistant { content } => (MessageKind::Assistant, content.len()),
        PromptTurn::Reasoning {
            provider_id,
            summaries,
            content,
            encrypted_content,
        } => (
            MessageKind::Reasoning,
            summaries
                .iter()
                .chain(provider_id)
                .chain(content)
                .chain(encrypted_content)
                .map(String::len)
                .sum(),
        ),
        PromptTurn::ToolCall {
            call_id,
            name,
            arguments,
        } => (
            MessageKind::ToolCall,
            call_id.len() + name.len() + arguments.len(),
        ),
        PromptTurn::ToolOutput { call_id, output } => {
            (MessageKind::ToolOutput, call_id.len() + output.len())
        }
        PromptTurn::Stopped { calls } => (
            MessageKind::Stopped,
            calls
                .iter()
                .map(|call| call.name.len() + call.arguments.len() + call.output.len())
                .sum(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use miso_core::config::ToolLimits;
    use miso_core::definitions::AgentCatalog;
    use miso_core::instructions::{InstructionFile, InstructionScope};
    use miso_core::projection::{RuntimeContext, prompt_projection_with_limits};
    use miso_core::prompt::{PromptMode, SystemContext};
    use miso_core::provider::types::TokenCounts;
    use miso_core::skills::SkillCatalog;
    use miso_core::todo::{TodoItem, TodoStatus};
    use miso_core::types::{
        CallCost, ContextFill, DelegatedResultTurn, ResultAttribution, ResultDeliveryState,
        RunOutcome, Session, Turn,
    };
    use miso_tools::SkillTool;
    use std::sync::{Arc, RwLock};
    use uuid::Uuid;

    fn report(
        estimate: &ContextEstimate,
        input: u64,
        used: u64,
        window: Option<u64>,
    ) -> ContextBreakdown {
        estimate.report(
            &"openai/test".parse().unwrap(),
            CallUsage {
                tokens: TokenCounts {
                    input,
                    output: 5,
                    cached: 0,
                },
                cost: CallCost::Unknown,
                context: ContextFill { used, window },
            },
        )
    }

    #[test]
    fn repeated_usage_reports_reconcile_leaves_in_projection_order() {
        let projection = PromptProjection::new(
            SystemContext::from_prompt_body("abc"),
            vec![
                PromptTurn::User {
                    content: "🙂".into(),
                },
                PromptTurn::ToolCall {
                    call_id: "1".into(),
                    name: "read".into(),
                    arguments: "passkey".into(),
                },
                PromptTurn::ToolOutput {
                    call_id: "1".into(),
                    output: "skill body".into(),
                },
            ],
        );
        let estimate = ContextEstimate::measure(
            &projection,
            &InstructionSet::default(),
            &ToolRegistry::default(),
            "code",
        );
        let tokens = |input, used, window| {
            report(&estimate, input, used, window)
                .items
                .into_iter()
                .map(|leaf| leaf.tokens)
                .collect::<Vec<_>>()
        };
        assert_eq!(tokens(10, 10, Some(40)), [1, 1, 3, 3, 2]);
        assert_eq!(tokens(10, 15, None), [1, 1, 3, 3, 5, 2]);
        assert_eq!(tokens(4, 4, Some(0)), [1, 1, 1, 1]);
        assert_eq!(tokens(1, 1, None), [0, 0, 1, 0]);
        assert_eq!(tokens(0, 0, Some(60)), [0, 0, 0, 0]);
        let breakdown = report(&estimate, 10, 15, None);
        assert_eq!(
            breakdown.items[4].kind,
            ContextKind::Message(MessageKind::Output)
        );
        assert_eq!(breakdown.items[5].kind, ContextKind::Other);
        let wire = serde_json::to_string(&breakdown).unwrap();
        for secret in ["🙂", "passkey", "skill body"] {
            assert!(!wire.contains(secret));
        }
    }

    #[test]
    fn reasoning_counts_the_projected_provider_id_without_exposing_it() {
        let projection = PromptProjection::new(
            SystemContext::from_prompt_body("mode"),
            vec![PromptTurn::Reasoning {
                provider_id: Some("rs_🙂".into()),
                summaries: vec!["a".into()],
                content: vec!["b".into()],
                encrypted_content: Some("cd".into()),
            }],
        );
        let estimate = ContextEstimate::measure(
            &projection,
            &InstructionSet::default(),
            &ToolRegistry::default(),
            "code",
        );
        let breakdown = report(&estimate, 100, 100, None);
        assert_eq!(
            breakdown.items[1].kind,
            ContextKind::Message(MessageKind::Reasoning)
        );
        assert_eq!(breakdown.items[1].tokens, 3);
        assert!(!serde_json::to_string(&breakdown).unwrap().contains("rs_🙂"));
    }

    #[test]
    fn only_projected_history_and_rendered_instructions_and_checklist_are_measured() {
        let result = Turn::DelegatedResult(DelegatedResultTurn::for_test(
            Uuid::new_v4(),
            Utc::now(),
            ResultAttribution {
                child_session_id: Uuid::new_v4(),
                definition: "general".into(),
                color: None,
                label: "Inspector".into(),
                assignment_number: 1,
                outcome: RunOutcome::Completed {
                    response: "secret".repeat(9000),
                },
                delivery: ResultDeliveryState::Accepted,
            },
        ));
        let instructions = InstructionSet::new(vec![
            InstructionFile::new(
                InstructionScope::Global,
                "/private/production/AGENTS.md",
                "secret",
            ),
            InstructionFile::new(InstructionScope::Local, "src/AGENTS.md", "confidential"),
        ]);
        let mode = PromptMode::new("code", "Code", "system").unwrap();
        let limits = ToolLimits {
            projection_tool_output_chars: 12.try_into().unwrap(),
            ..ToolLimits::default()
        };
        let projection = prompt_projection_with_limits(
            &mode,
            &instructions,
            &Session::with_turns_for_test(vec![result]),
            vec![],
            &limits,
        )
        .with_runtime_context(RuntimeContext {
            todos: vec![TodoItem {
                content: "private".into(),
                status: TodoStatus::Todo,
            }],
        });
        let estimate =
            ContextEstimate::measure(&projection, &instructions, &ToolRegistry::default(), "code");
        let breakdown = report(&estimate, 500, 500, None);
        let [PromptTurn::User { content }] = projection.turns() else {
            panic!("expected one delegated result")
        };
        assert!(content.contains("truncated"));
        // The system retains its own newline and the separators before the two files.
        assert_eq!(breakdown.items[0].tokens, 3);
        for (item, file) in breakdown.items[1..3].iter().zip(instructions.files()) {
            assert_eq!(item.tokens, file.rendered().len().div_ceil(4) as u64);
        }
        assert_eq!(
            breakdown.items[1].kind,
            ContextKind::Instruction("global · AGENTS.md".into())
        );
        assert_eq!(
            breakdown.items[2].kind,
            ContextKind::Instruction("local · src/AGENTS.md".into())
        );
        assert_eq!(breakdown.items[3].tokens, content.len().div_ceil(4) as u64);
        assert_eq!(
            breakdown.items[4].tokens,
            projection
                .runtime_checklist_message()
                .unwrap()
                .len()
                .div_ceil(4) as u64
        );
        let wire = serde_json::to_string(&breakdown).unwrap();
        for secret in ["secret", "confidential", "private"] {
            assert!(!wire.contains(secret));
        }
    }

    #[test]
    fn advertised_items_come_out_of_their_tools_and_restrictions_apply() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".agents/skills/review");
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(
            path.join("SKILL.md"),
            "---\nname: review\ndescription: hidden-description\n---\nsecret-body\n",
        )
        .unwrap();
        let limits = ToolLimits::default();
        let catalog = SkillCatalog::discover(None, dir.path(), None, &limits);
        let mut registry = ToolRegistry::default();
        registry
            .register(Arc::new(SkillTool::new(Arc::new(catalog), &limits)))
            .unwrap();
        registry
            .register_all(crate::tools::subagent::delegation_tools(
                &AgentCatalog::default(),
                Arc::new(RwLock::new(None)),
            ))
            .unwrap();
        let projection = PromptProjection::new(
            SystemContext::from_prompt_body("mode"),
            vec![PromptTurn::User {
                content: "hi".into(),
            }],
        )
        .with_tool_definitions(registry.eligible_definitions("code").cloned().collect());
        let breakdown = report(
            &ContextEstimate::measure(&projection, &InstructionSet::default(), &registry, "code"),
            5000,
            5000,
            None,
        );
        let listing =
            serde_json::json!({"name":"review","description":"hidden-description"}).to_string();
        let agent = "general: General-purpose agent for delegated work";
        for (def, entry) in projection
            .tool_definitions()
            .iter()
            .zip([listing.as_str(), agent])
        {
            assert!(def.description.contains(entry));
            let builtin = breakdown
                .items
                .iter()
                .find(|item| item.kind == ContextKind::Builtin(def.name.clone()))
                .unwrap();
            let bytes = def.name.len() + def.description.len() + def.parameters.to_string().len()
                - entry.len();
            assert_eq!(builtin.tokens, bytes.div_ceil(4) as u64);
        }
        assert!(breakdown.items.iter().any(
            |item| matches!(&item.kind,ContextKind::Skill { name, .. } if name=="review")
                && item.tokens == listing.len().div_ceil(4) as u64
        ));
        assert!(
            breakdown
                .items
                .iter()
                .any(|item| item.kind == ContextKind::Agent("general".into())
                    && item.tokens == agent.len().div_ceil(4) as u64)
        );
        let wire = serde_json::to_string(&breakdown).unwrap();
        assert!(!wire.contains("hidden-description"));
        assert!(!wire.contains("secret-body"));
        let child = registry.for_child("code", Some(&[]));
        let projection =
            projection.with_tool_definitions(child.eligible_definitions("code").cloned().collect());
        let breakdown = report(
            &ContextEstimate::measure(&projection, &InstructionSet::default(), &child, "code"),
            25,
            25,
            None,
        );
        assert_eq!(breakdown.items.len(), 3);
    }
}
