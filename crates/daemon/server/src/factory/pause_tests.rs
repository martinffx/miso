//! Provider Pauses through the real Provider pool.

use super::*;
use futures::StreamExt;
use miso_agent::{Command, Follower, LoopConfig, agent_task_with_subagents};
use miso_core::config::{Endpoint, ModelId, ProviderDefinition};
use miso_core::definitions::AgentCatalog;
use miso_core::projection::PromptTurn;
use miso_core::prompt::SystemContext;
use miso_core::protocol::Action;
use miso_core::provider::types::CallPurpose;
use miso_core::shell_permissions::{ShellPermissions, ShellRules};
use miso_core::types::{CallSettings, TurnStatus};
use miso_core::workspace_scope::WorkspaceScope;
use miso_session::{LiveSession, SessionStore, StartupSessionMode};
use miso_tools::ToolRegistry;
use std::time::Duration;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

const REPLY: &str = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}\n\n\
                     data: {\"type\":\"response.completed\",\"response\":{}}\n\n";

fn reply() -> ResponseTemplate {
    ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_string(REPLY)
}

fn refusal(retry_after: &str) -> ResponseTemplate {
    ResponseTemplate::new(429).insert_header("retry-after", retry_after)
}

/// A pool over one configured profile, `local`, served by `server`.
fn pool_on(server: &MockServer) -> ProviderPool {
    let mut config = Config::default();
    config.providers.with_definition(
        ProviderId::new("local").unwrap(),
        ProviderDefinition::configured(server.uri(), Endpoint::Responses, "PATH"),
    );
    ProviderPool::from_config("unused".into(), "miso".into(), &config)
}

async fn local(pool: &ProviderPool) -> Arc<ActiveProvider> {
    pool.get(&ProviderId::new("local").unwrap()).await.unwrap()
}

async fn first_event(provider: &ActiveProvider, model: &str) -> ProviderEvent {
    let scope = CallScope {
        session_id: Uuid::new_v4(),
        workspace_root: PathBuf::from("/work"),
        env: miso_core::project::ClientEnv::default(),
        purpose: CallPurpose::Conversation,
    };
    let projection = PromptProjection::new(
        SystemContext::from_prompt_body(""),
        vec![PromptTurn::User {
            content: "hi".into(),
        }],
    );
    let model: ModelId = format!("local/{model}").parse().unwrap();
    let mut stream = provider
        .stream(&scope, &projection, &CallSettings::with_model(model))
        .await;
    tokio::time::timeout(Duration::from_secs(10), stream.next())
        .await
        .expect("the call says something")
        .expect("an event")
}

#[tokio::test]
async fn two_handles_from_the_pool_share_a_pause_on_one_model_only() {
    let server = MockServer::start().await;
    // Long enough that the pause is still on when the later calls are made. Nothing waits it out.
    Mock::given(method("POST"))
        .respond_with(refusal("60"))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .respond_with(reply())
        .mount(&server)
        .await;
    let pool = pool_on(&server);
    let (one, two) = (local(&pool).await, local(&pool).await);
    let sent = async || server.received_requests().await.unwrap().len();

    assert!(matches!(
        first_event(&one, "first").await,
        ProviderEvent::Paused(_)
    ));
    assert!(matches!(
        first_event(&two, "first").await,
        ProviderEvent::Paused(_)
    ));
    assert_eq!(sent().await, 1, "a call was sent during the pause");

    assert_eq!(
        first_event(&two, "second").await,
        ProviderEvent::TextDelta("hi".into())
    );
    assert_eq!(sent().await, 2);
}

#[tokio::test]
async fn a_turn_through_the_loop_outlasts_a_refusal() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(refusal("0"))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .respond_with(reply())
        .mount(&server)
        .await;
    let pool = pool_on(&server);
    let root = local(&pool).await;

    let folder = Arc::new(tempfile::tempdir().unwrap());
    let store = SessionStore::for_test_in(&folder);
    let runtime = LiveSession::start_mode(store, StartupSessionMode::New).unwrap();
    let mut view = Follower::attach(runtime.feed_handle());
    let id = runtime.session().id();
    let (shell_permissions, rule_writer) = ShellPermissions::new(
        ShellRules::default(),
        ShellRules::default(),
        WorkspaceScope::new(folder.path().to_path_buf()),
    );
    let (commands, command_rx) = tokio::sync::mpsc::unbounded_channel();
    let task = tokio::spawn(agent_task_with_subagents(
        LoopConfig::new(command_rx, root, runtime, Arc::new(ToolRegistry::default())),
        Arc::new(pool),
        Arc::new(AgentCatalog::default()),
        1,
        shell_permissions,
        rule_writer,
    ));

    commands
        .send(Command::request(
            id,
            Action::SubmitComposer {
                submission_id: Uuid::new_v4(),
                text: "hello".into(),
            },
        ))
        .unwrap();

    view.session_until_within(Duration::from_secs(10), |session| {
        session.turns().iter().any(|turn| {
            turn.as_assistant().is_some_and(|assistant| {
                assistant.status() == TurnStatus::Finalized
                    && assistant.response_text().contains("hi")
            })
        })
    })
    .await;
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
    task.abort();
}
