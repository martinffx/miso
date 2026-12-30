mod approvals;
mod call_id_reuse;
mod call_scope;
mod claude_agent;
mod common;
mod file_refs_and_skills;
mod materialization;
mod persistence;
mod piped_text;
mod plan_review;
mod provider_pause;
mod questions;
mod settings;
mod shell_progress;
mod steering;
mod submitting_gap;
mod todo;
mod tool_lifecycle;
mod user_shell;

#[tokio::test]
async fn plan_enter_changes_the_next_call_only_after_valid_code_entry() {
    use common::*;
    use miso_core::config::ToolLimits;
    use miso_core::protocol::Action;
    use miso_core::provider::types::{ProviderEvent, StopReason};
    use miso_core::types::ToolItemStatus;
    use miso_session::StartupSessionMode;

    let dir = tempfile::tempdir().unwrap();
    let (live, _) = start_runtime(session_store(dir.path()), StartupSessionMode::New);
    let (commands, rx) = root_channel(live.session().id());
    let observations = ProviderObservations::default();
    let start = |id: &str| ProviderEvent::ToolCallStarted {
        item_id: id.into(),
        call_id: format!("call_{id}"),
        name: "plan".into(),
    };
    let complete = |id: &str, arguments: &str| ProviderEvent::ToolCallArgumentsDone {
        item_id: id.into(),
        arguments: arguments.into(),
    };
    let done = || ProviderEvent::Done {
        stop_reason: StopReason::EndTurn,
    };
    let provider = ScriptedProvider::new(
        vec![
            StreamScript::Finite(vec![
                start("bad"),
                complete("bad", r#"{"action":"enter","path":"outside"}"#),
                start("read"),
                complete("read", r#"{"action":"read"}"#),
                start("first"),
                start("second"),
                complete("second", r#"{"action":"enter"}"#),
                complete("first", r#"{"action":"enter"}"#),
                done(),
            ]),
            StreamScript::Finite(vec![done()]),
        ],
        observations.clone(),
    );
    let handle = tokio::spawn(run_agent_loop(LoopConfig {
        prompt_modes: mode_registry(),
        ..workspace_config(
            rx,
            provider,
            live,
            dir.path().to_owned(),
            ToolLimits::default(),
        )
    }));
    commands
        .send(Action::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: "plan this".into(),
        })
        .unwrap();
    let session = wait_for_snapshot(5000, |s| {
        s.turns().last().is_some_and(|t| {
            assistant_turn_status(t) == Some(miso_core::types::TurnStatus::Finalized)
        })
    })
    .await;
    drop(commands);
    handle.await.unwrap().unwrap();
    use ToolItemStatus::{Completed, Failed};
    assert_eq!(
        provider_tool_items(&session.turns()[1])
            .into_iter()
            .map(|t| t.status())
            .collect::<Vec<_>>(),
        [Failed, Failed, Completed, Failed]
    );
    assert_eq!(
        *observations.system_contexts.lock().unwrap(),
        ["code system\n", "plan system\n"]
    );
    let names = observations.tool_names.lock().unwrap();
    assert!(names[0].contains(&"write".into()));
    assert!(names[1].contains(&"plan".into()));
    assert!(!names[1].contains(&"write".into()));
}
