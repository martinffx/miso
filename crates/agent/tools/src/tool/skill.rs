use crate::tool::context::ToolOrigin;
use crate::tool::{
    GateRequest, Tool, ToolContext, ToolDefinition, ToolEligibility, ToolError, ToolOutput,
    ToolScope,
};
use miso_core::config::ToolLimits;
use miso_core::hash::sha256_hex;
use miso_core::skills::{SkillCatalog, read_skill_source, split_frontmatter};
use miso_core::tool::protocol::{SkillListing, ToolAttribution};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SkillArguments {
    name: String,
    #[serde(default)]
    arguments: String,
}

pub struct SkillTool {
    definition: ToolDefinition,
    listings: Vec<SkillListing>,
    catalog: Arc<SkillCatalog>,
    source_bytes: usize,
}

impl SkillTool {
    pub fn new(catalog: Arc<SkillCatalog>, limits: &ToolLimits) -> Self {
        let mut listings = Vec::new();
        let mut available = String::new();
        for skill in catalog
            .skills()
            .filter(|skill| !skill.metadata().disable_model_invocation)
        {
            if !available.is_empty() {
                available.push(',');
            }
            let metadata = skill.metadata();
            let entry =
                json!({"name":metadata.name,"description":metadata.description}).to_string();
            available.push_str(&entry);
            listings.push(SkillListing {
                name: metadata.name.clone(),
                source: skill.source().clone(),
                bytes: entry.len(),
            });
        }
        Self {
            definition: ToolDefinition {
                name: "skill".into(),
                description: format!(
                    "Load instructions for a named skill. Arguments are plain text. Resolve supporting resources against the returned base_directory using read. Available skills: [{available}]"
                ),
                eligibility: ToolEligibility::AllModes,
                scope: ToolScope::AllSessions,
                parameters: json!({"type":"object", "additionalProperties":false, "properties":{
                    "name":{"type":"string","minLength":1}, "arguments":{"type":"string"}
                }, "required":["name"]}),
            },
            listings,
            catalog,
            source_bytes: limits.skill_source_bytes.get(),
        }
    }
}

#[async_trait::async_trait]
impl Tool for SkillTool {
    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    fn attribution(&self) -> ToolAttribution<'_> {
        ToolAttribution::Skills(&self.listings)
    }

    async fn execute(
        &self,
        arguments: Value,
        mut context: ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let arguments: SkillArguments = serde_json::from_value(arguments).map_err(|_| {
            ToolError::failure(
                "invalid_arguments",
                "expected skill name and optional plain-text arguments",
            )
        })?;
        context.check_cancelled()?;
        let skill = self.catalog.get(&arguments.name).ok_or_else(|| {
            if self.catalog.is_blocked(&arguments.name) {
                ToolError::failure(
                    "invalid_skill",
                    "skill is blocked by an invalid startup package",
                )
            } else {
                ToolError::failure("unknown_skill", "skill is not in the startup catalog")
            }
        })?;
        let allowed = match context.origin() {
            ToolOrigin::User => skill.metadata().user_invocable,
            ToolOrigin::Model => !skill.metadata().disable_model_invocation,
        };
        if !allowed {
            return Err(ToolError::failure(
                "skill_invocation_disabled",
                "skill invocation is disabled for this origin",
            ));
        }
        context
            .permission(GateRequest::new(json!(arguments)))
            .await?;
        let base_directory = skill.base_directory().to_path_buf();
        let source_bytes = self.source_bytes;
        let cancellation = context.cancellation().clone();
        let output = tokio::task::spawn_blocking(move || {
            cancellation.check().map_err(ToolError::from)?;
            let source = read_skill_source(&base_directory, source_bytes)
                .map_err(|error| ToolError::failure(error.code, error.message))?;
            let (_, body) = split_frontmatter(&source).map_err(|message| ToolError::failure("invalid_skill", message))?;
            Ok::<_, ToolError>(ToolOutput {
                text: body.into(),
                data: Some(Box::new(json!({"name":arguments.name, "base_directory":base_directory, "arguments":arguments.arguments}))),
                source_sha256: Some(sha256_hex(body)),
                ..Default::default()
            })
        }).await.map_err(|error| ToolError::failure("io", error.to_string()))??;
        context.check_cancelled()?;
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool::{Scheduler, SchedulerEvent, ToolInvocation, ToolResult, ToolStatus};
    use std::fs;
    use std::num::NonZeroUsize;
    use tempfile::tempdir;

    fn setup(
        root: &std::path::Path,
        flags: &str,
        limits: &ToolLimits,
    ) -> (SkillTool, std::path::PathBuf) {
        let dir = root.join(".agents/skills/review");
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("SKILL.md");
        fs::write(&file, format!("---\nname: review\ndescription: unique-review-description\n{flags}---\nOriginal body\n")).unwrap();
        let catalog = Arc::new(SkillCatalog::discover(None, root, None, limits));
        (SkillTool::new(catalog, limits), file)
    }

    async fn run(tool: SkillTool, args: Value, user: bool) -> ToolResult {
        let mut scheduler = Scheduler::new();
        let invocation = ToolInvocation::registered(0, uuid::Uuid::new_v4(), Arc::new(tool), args);
        if user {
            scheduler.admit_user_materialization(invocation);
        } else {
            scheduler.admit(invocation);
        }
        loop {
            match tokio::time::timeout(std::time::Duration::from_secs(2), scheduler.next_event())
                .await
                .unwrap()
                .unwrap()
            {
                SchedulerEvent::Started { item_id, .. } => {
                    scheduler.acknowledge_started(item_id);
                }
                SchedulerEvent::Finished { result, .. } => return result,
                _ => {}
            }
        }
    }

    #[tokio::test]
    async fn scheduler_origin_enforces_all_flag_combinations_and_catalog_filtering() {
        for user_allowed in [false, true] {
            for model_disabled in [false, true] {
                for user in [false, true] {
                    let root = tempdir().unwrap();
                    let (tool, _) = setup(
                        root.path(),
                        &format!(
                            "user-invocable: {user_allowed}\ndisable-model-invocation: {model_disabled}\n"
                        ),
                        &ToolLimits::default(),
                    );
                    assert_eq!(
                        tool.definition()
                            .description
                            .contains("unique-review-description"),
                        !model_disabled
                    );
                    assert!(tool.definition().eligibility.allows("plan"));
                    let result = run(
                        tool,
                        json!({"name":"review","arguments":"$HOME @file $(touch nope)"}),
                        user,
                    )
                    .await;
                    let allowed = if user { user_allowed } else { !model_disabled };
                    assert_eq!(result.status() == ToolStatus::Completed, allowed);
                    if allowed {
                        let output = result.output().unwrap().clone();
                        assert_eq!(output.text, "Original body\n");
                        assert_eq!(
                            output.data.as_ref().unwrap()["arguments"],
                            "$HOME @file $(touch nope)"
                        );
                        assert_eq!(output.source_sha256, Some(sha256_hex(b"Original body\n")));
                    } else {
                        assert_eq!(result.code(), Some("skill_invocation_disabled"));
                    }
                }
            }
        }
    }

    #[test]
    fn attribution_counts_only_the_advertised_json_entry_with_escapes() {
        let root = tempdir().unwrap();
        for (name, flags) in [
            ("review", ""),
            ("hidden", "disable-model-invocation: true\n"),
        ] {
            let dir = root.path().join(".agents/skills").join(name);
            fs::create_dir_all(&dir).unwrap();
            fs::write(
                dir.join("SKILL.md"),
                format!("---\nname: {name}\ndescription: 'say \"hé\"'\n{flags}---\nBody\n"),
            )
            .unwrap();
        }
        let limits = ToolLimits::default();
        let catalog = SkillCatalog::discover(None, root.path(), None, &limits);
        let tool = SkillTool::new(Arc::new(catalog), &limits);
        let entry = json!({"name":"review","description":"say \"hé\""}).to_string();
        assert!(
            tool.definition()
                .description
                .ends_with(&format!("[{entry}]"))
        );
        let ToolAttribution::Skills(entries) = tool.attribution() else {
            panic!("expected Skills")
        };
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "review");
        assert_eq!(entries[0].bytes, entry.len());
        assert!(matches!(
            entries[0].source,
            miso_core::skills::SkillSource::Project(_)
        ));
    }

    #[tokio::test]
    async fn loader_reads_after_gate_and_keeps_startup_metadata() {
        let root = tempdir().unwrap();
        let (tool, file) = setup(root.path(), "", &ToolLimits::default());
        let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
        let task =
            tokio::spawn(async move { tool.execute(json!({"name":"review"}), context).await });
        let gate = runtime.requests.recv().await.unwrap();
        assert_eq!(
            gate.request.arguments,
            json!({"name":"review","arguments":""})
        );
        fs::write(
            file,
            "---\nname: changed\ndisable-model-invocation: true\n---\nNew body\n",
        )
        .unwrap();
        gate.decision.send(Ok(())).unwrap();
        let output = task.await.unwrap().unwrap();
        assert_eq!(output.text, "New body\n");
        let data = output.data.unwrap();
        assert_eq!(data["name"], "review");
        assert_eq!(
            data["base_directory"],
            root.path()
                .join(".agents/skills/review")
                .canonicalize()
                .unwrap()
                .to_str()
                .unwrap()
        );
    }

    #[tokio::test]
    async fn loader_rejects_unknown_blocked_and_spoofed_requests() {
        for args in [
            json!({"name":"missing"}),
            json!({"name":"review","origin":"user"}),
        ] {
            let root = tempdir().unwrap();
            let (tool, _) = setup(
                root.path(),
                "disable-model-invocation: true\n",
                &ToolLimits::default(),
            );
            let result = run(tool, args, false).await;
            assert_eq!(result.status(), ToolStatus::Failed);
        }
        let root = tempdir().unwrap();
        let (_, file) = setup(root.path(), "", &ToolLimits::default());
        fs::write(file, "broken").unwrap();
        let catalog = Arc::new(SkillCatalog::discover(
            None,
            root.path(),
            None,
            &ToolLimits::default(),
        ));
        let result = run(
            SkillTool::new(catalog, &ToolLimits::default()),
            json!({"name":"review"}),
            true,
        )
        .await;
        assert_eq!(result.code(), Some("invalid_skill"));
    }

    #[tokio::test]
    async fn loader_handles_changed_missing_invalid_and_oversized_sources() {
        for (contents, code) in [
            (None, "not_found"),
            (Some(vec![0xff]), "invalid_utf8"),
            (Some(b"broken".to_vec()), "invalid_skill"),
            (Some(vec![b'a'; 513]), "too_large"),
        ] {
            let root = tempdir().unwrap();
            let limits = ToolLimits {
                skill_source_bytes: NonZeroUsize::new(512).unwrap(),
                ..Default::default()
            };
            let (tool, file) = setup(root.path(), "", &limits);
            if let Some(contents) = contents {
                fs::write(file, contents).unwrap();
            } else {
                fs::remove_file(file).unwrap();
            }
            let result = run(tool, json!({"name":"review"}), false).await;
            assert_eq!(result.code(), Some(code));
        }
    }

    #[tokio::test]
    async fn cancelled_skill_does_not_read_after_gate() {
        let root = tempdir().unwrap();
        let (tool, _) = setup(root.path(), "", &ToolLimits::default());
        let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
        let task =
            tokio::spawn(async move { tool.execute(json!({"name":"review"}), context).await });
        let gate = runtime.requests.recv().await.unwrap();
        runtime.cancellation.cancel();
        let _ = gate.decision.send(Ok(()));
        assert_eq!(task.await.unwrap(), Err(ToolError::cancelled()));
    }
}
