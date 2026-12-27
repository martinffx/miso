//! The user's skill and `@file` reference load in the Subagent, as the user's own text: main
//! reads the text once and the Subagent loads what it names.

use super::*;
use miso_core::tool::{
    GateRequest, Tool, ToolContext, ToolDefinition, ToolEligibility, ToolError, ToolOutput,
    ToolScope,
};
use miso_core::types::UserTurnStatus;

/// A tool that answers at once, so a load that ran shows as an item of the User Turn.
struct Load(ToolDefinition);

impl Load {
    fn tool(name: &str) -> Arc<dyn Tool> {
        Arc::new(Self(ToolDefinition {
            name: name.into(),
            description: "test".into(),
            parameters: serde_json::json!({"type":"object"}),
            eligibility: ToolEligibility::AllModes,
            scope: ToolScope::AllSessions,
        }))
    }
}

#[async_trait::async_trait]
impl Tool for Load {
    fn definition(&self) -> &ToolDefinition {
        &self.0
    }

    async fn execute(
        &self,
        args: serde_json::Value,
        mut context: ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        context.permission(GateRequest::new(args)).await?;
        Ok(format!("LOADED-{}", self.0.name).into())
    }
}

fn loading_context() -> LaunchContext {
    let mut tools = ToolRegistry::default();
    tools
        .register_all(vec![Load::tool("read"), Load::tool("skill")])
        .unwrap();
    LaunchContext {
        tools: Arc::new(tools),
        ..context()
    }
}

/// The tools each Ready User Turn of `session` carries, by turn, for turns whose text has `text`.
fn loaded_by(session: &Session, text: &str) -> Option<Vec<String>> {
    session.turns().iter().find_map(|turn| {
        let user = turn.as_user()?;
        (user.status() == UserTurnStatus::Ready && user.text().contains(text)).then(|| {
            user.tool_items()
                .iter()
                .map(|t| t.name().to_owned())
                .collect()
        })
    })
}

#[tokio::test]
async fn a_skill_and_an_at_file_reference_load_in_the_subagent() {
    let mut rig = Rig::start(Setup {
        skills: vec!["review"],
        ..Setup::default()
    });
    let child = rig.spawn_with("general", loading_context()).await;

    for (text, tool) in [
        ("/review the parser", "skill"),
        ("look at @notes.txt", "read"),
    ] {
        let (_, answer) = rig.text(child, text);
        assert!(is_accepted(&reply(answer).await), "{text}");
        let seen = rig
            .follower
            .child_until(child, |s| loaded_by(s, text).is_some())
            .await;
        assert_eq!(
            loaded_by(&seen, text),
            Some(vec![tool.to_owned()]),
            "{text}"
        );
    }
    assert_eq!(rig.recorded().len(), 2);
    assert_eq!(rig.main_calls(), 0);
    rig.finish().await;
}
