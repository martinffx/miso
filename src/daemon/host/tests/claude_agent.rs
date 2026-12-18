use super::*;

#[tokio::test]
async fn the_host_gives_claude_agent_the_configured_claude_code_prompt() {
    use crate::agent::projection::{PromptProjection, PromptTurn};
    use crate::provider::claude_agent::tests::fake_claude::{FakeClaude, says};
    use crate::provider::trait_def::Provider;
    use crate::provider::types::{CallPurpose, CallScope, ProviderEvent};
    use futures::StreamExt;

    let f = Fixture::new();
    let (host, _) = f.host(&Config {
        claude_code_prompt: false,
        ..Config::default()
    });
    let provider = host
        .providers()
        .get(&crate::config::ProviderId::new("claude-agent").unwrap())
        .await
        .unwrap();
    let claude = FakeClaude::new();
    claude.reply(says("hi"));
    let scope = CallScope {
        session_id: uuid::Uuid::new_v4(),
        workspace_root: f.launch("work"),
        env: claude.env(&[]),
        purpose: CallPurpose::Conversation,
    };
    let projection = PromptProjection::new(
        crate::prompt::SystemContext::from_prompt_body("Be Miso."),
        vec![PromptTurn::User {
            content: "hello".into(),
        }],
    );
    let settings = CallSettings {
        model: "claude-agent/opus".parse().unwrap(),
        reasoning_effort: None,
    };
    let mut stream = provider.stream(&scope, &projection, &settings).await;
    while let Some(event) = stream.next().await {
        if matches!(event, ProviderEvent::Done { .. } | ProviderEvent::Error(_)) {
            break;
        }
    }

    // `false` replaces Claude Code's prompt; the default would append to it.
    let request = &claude.starts()[0].handshake["request"];
    assert!(request["appendSystemPrompt"].is_null(), "{request}");
    assert!(
        request["systemPrompt"][0]
            .as_str()
            .is_some_and(|prompt| prompt.starts_with("Be Miso.")),
        "{request}"
    );
}

/// A root and its subagent each start their own `claude`, in the Session's Client Environment.
/// Without it neither finds `claude` on its PATH.
#[tokio::test]
async fn a_root_and_its_subagent_run_claude_in_the_sessions_environment() {
    use crate::agent::types::{ResultDeliveryState, Turn};
    use crate::provider::claude_agent::tests::fake_claude::{FakeClaude, calls, says};
    use serde_json::json;

    let claude = FakeClaude::new();
    // The root's first reply delegates. Root and child race for the rest, so all are alike.
    claude.reply(calls(&[(
        "toolu_1",
        "subagent",
        json!({"action": "start", "description": "Child", "prompt": "Say ok"}),
    )]));
    for _ in 0..8 {
        claude.reply(says("ok"));
    }
    let f = Fixture::new();
    let (host, _) = f.host(&Config::default());
    let provider = host
        .providers()
        .get(&crate::config::ProviderId::new("claude-agent").unwrap())
        .await
        .unwrap();
    let settings = CallSettings {
        model: "claude-agent/opus".parse().unwrap(),
        reasoning_effort: None,
    };
    let root = host
        .start_root(
            f.startup(&f.launch("work"), claude.env(&[("SHELL", "/bin/sh")])),
            settings,
            provider,
        )
        .unwrap();
    let root_id = root.live_session.session().id();
    let (commands, command_rx) = tokio::sync::mpsc::unbounded_channel();
    let mut view = Follower::attach(&root).await;
    let task = root.spawn(command_rx);
    commands
        .send(Command::request(
            root_id,
            Action::SubmitComposer {
                submission_id: uuid::Uuid::new_v4(),
                text: "Delegate one assignment".into(),
            },
        ))
        .unwrap();

    // The child's result reaches the root, which answers it.
    tokio::time::timeout(
        Duration::from_secs(10),
        view.session_until(|session| {
            let turns: Vec<&Turn> = session.turns().iter().map(|turn| &**turn).collect();
            let delivered = turns.iter().position(|turn| {
                matches!(turn, Turn::DelegatedResult(turn)
                    if turn.attribution().delivery == ResultDeliveryState::Accepted)
            });
            delivered.is_some_and(|at| {
                turns[at..].iter().any(|turn| {
                    matches!(turn, Turn::Assistant(turn) if turn.response_text().contains("ok"))
                })
            })
        }),
    )
    .await
    .expect("the child's result reaches the root");

    commands.send(Command::Shutdown).unwrap();
    task.await.unwrap().unwrap();
    assert_eq!(
        claude.starts().len(),
        2,
        "one claude for the root, one for the child"
    );
}
