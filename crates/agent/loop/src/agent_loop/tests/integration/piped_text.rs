//! `Action::SubmitPiped`: the prompt's text is resolved as a submission, the piped text is not.
use super::common::*;
use miso_core::config::ToolLimits;
use miso_core::projection::PromptTurn;
use miso_core::protocol::{Action, Reply};
use miso_core::skills::SkillCatalog;
use miso_core::types::event::Rejection;
use miso_core::types::{PipedText, Turn, UserMessage};
use miso_session::StartupSessionMode;
use std::fs;
use std::sync::Arc;
use uuid::Uuid;

/// Text that would load a file and a Skill, and run a built-in, if anything read it.
const DIFF: &str = "@@ -1,2 +1,2 @@\n-old\n+see @context.txt\n/clear\n/review it\n";

fn piped(text: &str) -> Action {
    Action::SubmitPiped {
        submission_id: Uuid::new_v4(),
        text: text.into(),
        piped: PipedText::parse(DIFF).unwrap(),
    }
}

/// An agent in a workspace that holds `context.txt` and the `review` Skill.
fn start() -> (ShellTestAgent, [tempfile::TempDir; 2]) {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    fs::write(workspace.path().join("context.txt"), "file context").unwrap();
    let package = workspace.path().join(".agents/skills/review");
    fs::create_dir_all(&package).unwrap();
    fs::write(
        package.join("SKILL.md"),
        "---\nname: review\ndescription: Review code\n---\nSKILL BODY",
    )
    .unwrap();
    let limits = ToolLimits::default();
    let skills = Arc::new(SkillCatalog::discover(
        None,
        workspace.path(),
        None,
        &limits,
    ));
    let agent = ShellTestAgent::start_with_skills(
        &session_store(state.path()),
        workspace.path(),
        StartupSessionMode::New,
        vec![],
        limits,
        skills,
    );
    (agent, [workspace, state])
}

/// The names of the tools the first User Turn loaded, and the first prompt the model got.
async fn first_turn(agent: &ShellTestAgent) -> (Vec<String>, Vec<PromptTurn>) {
    wait_for_prompt_count(&agent.observations, 1).await;
    let session = agent.published();
    let Turn::User(user) = &*session.turns()[0] else {
        panic!("a User Turn comes first");
    };
    let loaded = user.tool_items().iter().map(|t| t.name().to_owned());
    let prompt = agent.observations.prompts.lock().unwrap()[0].clone();
    (loaded.collect(), prompt)
}

fn user_messages(prompt: &[PromptTurn]) -> Vec<&str> {
    prompt
        .iter()
        .filter_map(|turn| match turn {
            PromptTurn::User { content } => Some(content.as_str()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn piped_text_reaches_the_model_unchanged_and_loads_nothing() {
    let (agent, _dirs) = start();
    let sent = agent.commands.request(piped("review this diff"));
    wait_for_submission_accepted(sent).await;

    let (loaded, prompt) = first_turn(&agent).await;

    assert!(loaded.is_empty(), "loaded {loaded:?}");
    assert_eq!(
        user_messages(&prompt),
        ["review this diff", &format!("Piped input (data):\n{DIFF}")]
    );
    agent.shutdown().await;
}

#[tokio::test]
async fn files_and_skills_named_in_the_prompt_text_still_load() {
    for (text, tool, content) in [
        ("review with @context.txt", "read", "file context"),
        ("/review carefully", "skill", "SKILL BODY"),
    ] {
        let (agent, _dirs) = start();
        let sent = agent.commands.request(piped(text));
        wait_for_submission_accepted(sent).await;

        let (loaded, prompt) = first_turn(&agent).await;

        assert_eq!(loaded, [tool], "{text}");
        assert!(
            prompt.iter().any(|turn| matches!(
                turn,
                PromptTurn::ToolOutput { output, .. } if output.contains(content)
            )),
            "{text}: {prompt:?}"
        );
        assert!(
            user_messages(&prompt).contains(&format!("Piped input (data):\n{DIFF}").as_str()),
            "{text}: {prompt:?}"
        );
        agent.shutdown().await;
    }
}

#[tokio::test]
async fn a_built_in_is_refused_and_earlier_failures_stay() {
    let (agent, _dirs) = start();
    let sent = agent.commands.request(Action::SubmitComposer {
        submission_id: Uuid::new_v4(),
        text: "see @missing.txt".into(),
    });
    wait_for_submission_accepted(sent).await;
    wait_for_published(2000, |s| !s.live().preparation_failures().is_empty()).await;
    // No call waits for this answer, so the loop publishes an error.
    let stray = agent.commands.request(Action::ToolResponse {
        tool_item_id: Uuid::new_v4(),
        response: Box::new(UserMessage::new("stray")),
    });
    stray.await.unwrap();
    let before = agent.published();
    assert!(before.live().error().is_some());

    for text in ["/clear", "/clear now", "/config", "/help", "/quit"] {
        let reply = agent.commands.request(piped(text)).await.unwrap();

        assert!(matches!(reply, Reply::Failed { .. }), "{text}: {reply:?}");
        let after = agent.published();
        assert_eq!(after.live().error(), before.live().error(), "{text}");
        assert_eq!(
            after.live().preparation_failures(),
            before.live().preparation_failures(),
            "{text}"
        );
        assert!(after.turns().is_empty(), "{text}");
    }
    agent.shutdown().await;
}

#[tokio::test]
async fn prompt_text_over_the_input_limit_is_refused() {
    let (agent, _dirs) = start();
    let text = "é".repeat(miso_core::input_limits::MAX_USER_INPUT_CHARS + 1);

    let reply = agent.commands.request(piped(&text)).await.unwrap();

    assert_eq!(
        reply,
        Reply::Rejected {
            reason: Rejection::TooLarge
        }
    );
    assert!(agent.published().turns().is_empty());
    agent.shutdown().await;
}
