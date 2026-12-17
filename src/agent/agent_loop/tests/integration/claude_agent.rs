//! The real loop on the real `ClaudeAgentProvider`, with a scripted `claude`.
use super::common::*;
use crate::agent::agent_loop::LoopWiring;
use crate::agent::live_session::StartupSessionMode;
use crate::agent::protocol::{Action, Decision};
use crate::agent::types::TurnStatus;
use crate::config::ToolLimits;
use crate::project::SessionOrigin;
use crate::provider::claude_agent::ClaudeAgentProvider;
use crate::provider::claude_agent::tests::fake_claude::{FakeClaude, Given, calls, says};
use crate::session_store::SessionStore;
use std::sync::Arc;
use uuid::Uuid;

#[tokio::test]
async fn an_approved_call_continues_in_the_process_that_asked_for_it() {
    let claude = FakeClaude::new();
    let command = serde_json::json!({"command": "printf ran | tee ran.txt"});
    claude.reply(calls(&[("toolu_1", "shell", command)]));
    claude.reply(says("all done"));

    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path().canonicalize().unwrap();
    let origin = SessionOrigin::new(root.clone(), root.clone()).unwrap();
    let store = SessionStore::new(state.path().into(), project(), origin);
    let (runtime, session) = start_runtime(store, StartupSessionMode::New);
    let (commands, rx) = root_channel(session.id());
    let config = sh_workspace_config(
        rx,
        ClaudeAgentProvider::new(true),
        runtime,
        root.clone(),
        ToolLimits::default(),
        Arc::default(),
    );
    let run = tokio::spawn(run_agent_loop(LoopConfig {
        wiring: LoopWiring {
            env: claude.env(&[]),
            ..config.wiring
        },
        ..config
    }));

    commands
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "run it".into(),
        })
        .unwrap();
    let waiting = wait_for_awaiting_approvals().await;
    assert_eq!(claude.starts()[0].only_text(), "run it");
    assert!(!root.join("ran.txt").exists());

    commands
        .send(Action::ToolApproval {
            tool_item_id: waiting.calls[0].tool_item_id,
            decision: Decision::Approve { note: None },
        })
        .unwrap();
    let session = wait_for_snapshot(5_000, |session| {
        session
            .turns()
            .last()
            .and_then(|turn| assistant_turn_status(turn))
            == Some(TurnStatus::Finalized)
    })
    .await;
    let reply = session.turns().last().and_then(|t| assistant_turn_text(t));
    assert_eq!(reply.as_deref(), Some("all done"));
    assert!(root.join("ran.txt").exists());

    let [start] = claude.starts().try_into().ok().expect("exactly one start");
    let [Given::Text(_), Given::Answer { call, output }] = &start.given[..] else {
        panic!("{:?}", start.given);
    };
    assert_eq!(call, "toolu_1");
    assert!(output.contains("ran"), "{output}");

    drop(commands);
    run.await.unwrap().unwrap();
}
