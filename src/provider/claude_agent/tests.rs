//! `ClaudeAgentProvider` through `trait Provider`, on a scripted `claude`.

use super::*;
use crate::agent::projection::PromptTurn;
use crate::agent::types::Effort;
use crate::config::ModelId;
use crate::project::ClientEnv;
use crate::prompt::SystemContext;
use crate::provider::factory::{ActiveProvider, ProviderPool};
use crate::provider::openai::OpenAiProvider;
use crate::provider::types::{ProviderError, StopReason};
use crate::tool::{ToolDefinition, ToolEligibility, ToolScope};
use fake_claude::{FakeClaude, Given, calls, calls_and_gives_up, says, then_dies};
use futures::StreamExt;
use serde_json::json;
use std::time::Duration;

pub(crate) mod fake_claude;
mod lifetime;

/// One Session on a provider, as the Agent loop calls it.
struct Chat<P = ClaudeAgentProvider> {
    claude: FakeClaude,
    provider: Arc<P>,
    scope: CallScope,
    settings: CallSettings,
    system: String,
    tools: Vec<ToolDefinition>,
    turns: Vec<PromptTurn>,
}

impl Chat {
    fn new() -> Self {
        Self::on(Arc::new(ClaudeAgentProvider::new(true)))
    }
}

impl<P: Provider + Send + Sync> Chat<P> {
    fn on(provider: Arc<P>) -> Self {
        let claude = FakeClaude::new();
        let scope = CallScope {
            session_id: Uuid::new_v4(),
            workspace_root: std::env::temp_dir(),
            env: claude.env(&[]),
            purpose: CallPurpose::Conversation,
        };
        Self {
            claude,
            provider,
            scope,
            settings: CallSettings {
                model: model("opus"),
                reasoning_effort: Some(Effort::High),
            },
            system: "Be Miso.".into(),
            tools: vec![tool("read", "Reads a file")],
            turns: Vec::new(),
        }
    }

    fn user(&mut self, text: &str) {
        self.turns.push(PromptTurn::User {
            content: text.into(),
        });
    }

    fn assistant(&mut self, text: &str) {
        self.turns.push(PromptTurn::Assistant {
            content: text.into(),
        });
    }

    /// The call `id` to `read`, settled with `output`.
    fn read(&mut self, id: &str, output: &str) {
        self.turns.extend([
            PromptTurn::ToolCall {
                call_id: id.into(),
                name: "read".into(),
                arguments: PATH.into(),
            },
            PromptTurn::ToolOutput {
                call_id: id.into(),
                output: output.into(),
            },
        ]);
    }

    async fn stream(&self) -> Pin<Box<dyn Stream<Item = ProviderEvent> + Send>> {
        let projection = PromptProjection::new(
            SystemContext::from_prompt_body(&self.system),
            self.turns.clone(),
        )
        .with_tool_definitions(self.tools.clone());
        self.provider
            .stream(&self.scope, &projection, &self.settings)
            .await
    }

    /// The events of one Provider Call, which the loop reads up to `Done` or `Error` and no further.
    async fn call(&self) -> Vec<ProviderEvent> {
        drain(self.stream().await).await
    }

    /// The user says `text` and Claude replies `reply`, all in the history after it.
    async fn exchange(&mut self, text: &str, reply: &str) {
        self.claude.reply(says(reply));
        self.user(text);
        assert_eq!(self.call().await, said(reply));
        self.assistant(reply);
    }

    /// Claude asks to `read` as call `toolu_1`, and waits.
    async fn ask_to_read(&mut self) {
        self.claude.reply(calls(&[("toolu_1", "read", path())]));
        self.user("look");
        assert_eq!(self.call().await, called(&["toolu_1"]));
    }

    fn start_count(&self) -> usize {
        self.claude.starts().len()
    }
}

async fn drain(
    mut stream: Pin<Box<dyn Stream<Item = ProviderEvent> + Send>>,
) -> Vec<ProviderEvent> {
    let mut events = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(event) = stream.next().await {
            let last = matches!(event, ProviderEvent::Done { .. } | ProviderEvent::Error(_));
            events.push(event);
            if last {
                return;
            }
        }
        panic!("ended without a terminal event: {events:?}");
    })
    .await
    .expect("the call ends");
    events
}

const PATH: &str = r#"{"path":"a"}"#;

fn path() -> serde_json::Value {
    json!({"path": "a"})
}

fn model(name: &str) -> ModelId {
    // No part of the profile may reach `claude`.
    format!("claude-agent/{name}").parse().unwrap()
}

fn tool(name: &str, description: &str) -> ToolDefinition {
    ToolDefinition {
        name: name.into(),
        description: description.into(),
        parameters: json!({"type": "object"}),
        eligibility: ToolEligibility::AllModes,
        scope: ToolScope::AllSessions,
    }
}

const DONE: ProviderEvent = ProviderEvent::Done {
    stop_reason: StopReason::EndTurn,
};

fn said(text: &str) -> Vec<ProviderEvent> {
    vec![ProviderEvent::TextDelta(text.into()), DONE]
}

/// Calls to `read`.
fn called(ids: &[&str]) -> Vec<ProviderEvent> {
    ids.iter()
        .flat_map(|id| {
            [
                ProviderEvent::ToolCallStarted {
                    item_id: (*id).into(),
                    call_id: (*id).into(),
                    name: "read".into(),
                },
                ProviderEvent::ToolCallArgumentsDelta {
                    item_id: (*id).into(),
                    delta: PATH.into(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: (*id).into(),
                    arguments: PATH.into(),
                },
            ]
        })
        .chain([DONE])
        .collect()
}

fn answer(call: &str, output: &str) -> Given {
    Given::Answer {
        call: call.into(),
        output: output.into(),
    }
}

fn text(text: &str) -> Given {
    Given::Text(text.into())
}

#[tokio::test]
async fn the_first_call_starts_claude_with_the_sessions_settings_and_text() {
    let mut chat = Chat::new();
    chat.exchange("hello", "hi").await;

    let [start] = chat.claude.starts().try_into().ok().unwrap();
    assert!(start.argv.contains(&"--model=opus".into()));
    assert!(start.argv.contains(&"--effort=high".into()));
    assert!(start.argv.contains(&"--allowedTools=mcp__miso__*".into()));
    assert_eq!(
        start.directory.canonicalize().unwrap(),
        chat.scope.workspace_root.canonicalize().unwrap()
    );
    assert_eq!(start.tools[0]["name"], "read");
    assert_eq!(start.tools[0]["description"], "Reads a file");
    assert_eq!(start.tools[0]["inputSchema"], json!({"type": "object"}));
    assert_eq!(start.only_text(), "hello");
}

#[tokio::test]
async fn an_unset_effort_is_left_to_claude_code() {
    let mut chat = Chat::new();
    chat.settings.reasoning_effort = None;
    chat.exchange("hello", "hi").await;
    let start = chat.claude.starts().remove(0);
    assert!(!start.argv.iter().any(|arg| arg.starts_with("--effort")));
}

#[tokio::test]
async fn misos_prompt_is_added_to_claude_codes_or_replaces_it() {
    for (claude_code_prompt, field) in [(true, "appendSystemPrompt"), (false, "systemPrompt")] {
        let mut chat = Chat::on(Arc::new(ClaudeAgentProvider::new(claude_code_prompt)));
        let long = "x".repeat(4097);
        chat.tools = vec![
            tool("read", "Reads a file"),
            tool("spawn_agent", &long),
            tool("edit", &"y".repeat(4096)),
        ];
        chat.exchange("hello", "hi").await;

        let request = chat.claude.starts()[0].handshake["request"].take();
        let prompt = match field {
            "systemPrompt" => &request[field][0],
            _ => &request[field],
        };
        let prompt = prompt.as_str().expect(field);
        assert!(prompt.starts_with("Be Miso.\n"));
        assert!(prompt.contains("running in Miso through Claude Code"));
        // Claude Code cuts the one that is too long.
        assert!(prompt.contains("mcp__miso__spawn_agent") && prompt.contains(&long));
        assert!(!prompt.contains("Reads a file") && !prompt.contains("yyy"));
        let prompts = ["appendSystemPrompt", "systemPrompt"];
        assert_eq!(prompts.iter().filter(|p| !request[p].is_null()).count(), 1);
    }
}

#[tokio::test]
async fn an_idle_process_is_sent_only_the_new_text() {
    let mut chat = Chat::new();
    chat.exchange("hello", "hi").await;
    chat.exchange("more", "sure").await;

    let [start] = chat.claude.starts().try_into().ok().unwrap();
    assert_eq!(start.given, [text("hello"), text("more")]);
}

#[tokio::test]
async fn a_waiting_process_is_given_each_result() {
    let mut chat = Chat::new();
    chat.claude.reply(calls(&[
        ("toolu_1", "read", path()),
        ("toolu_2", "read", path()),
    ]));
    chat.user("look");
    assert_eq!(chat.call().await, called(&["toolu_1", "toolu_2"]));

    chat.read("toolu_1", "one");
    chat.read("toolu_2", "two");
    chat.claude.reply(says("seen"));
    assert_eq!(chat.call().await, said("seen"));

    let [start] = chat.claude.starts().try_into().ok().unwrap();
    assert_eq!(
        start.given,
        [
            text("look"),
            answer("toolu_1", "one"),
            answer("toolu_2", "two")
        ]
    );
}

#[tokio::test]
async fn text_sent_while_tools_ran_goes_out_before_the_results() {
    let mut chat = Chat::new();
    chat.ask_to_read().await;
    chat.read("toolu_1", "one");
    chat.user("and hurry");
    chat.claude.reply(says("seen"));
    assert_eq!(chat.call().await, said("seen"));

    let [start] = chat.claude.starts().try_into().ok().unwrap();
    assert_eq!(
        start.given,
        [text("look"), text("and hurry"), answer("toolu_1", "one")]
    );
}

#[tokio::test]
async fn a_history_claude_has_not_seen_is_replayed_to_a_new_process() {
    let mut chat = Chat::new();
    chat.exchange("hello", "hi").await;
    chat.assistant("said by another model");
    chat.exchange("more", "sure").await;

    let starts = chat.claude.starts();
    assert_eq!(starts.len(), 2);
    assert!(starts[1].only_text().contains("said by another model"));
    assert!(starts[1].only_text().ends_with("more"));
}

#[tokio::test]
async fn a_changed_launch_setting_replays_to_a_new_process() {
    let elsewhere = tempfile::tempdir().unwrap();
    type Change<'a> = (&'a str, Box<dyn Fn(&mut Chat) + 'a>);
    let changes: [Change; 6] = [
        ("model", Box::new(|c| c.settings.model = model("haiku"))),
        (
            "effort",
            Box::new(|c| c.settings.reasoning_effort = Some(Effort::Low)),
        ),
        (
            "directory",
            Box::new(|c| c.scope.workspace_root = elsewhere.path().into()),
        ),
        (
            "environment",
            Box::new(|c| c.scope.env = c.claude.env(&[("NEW", "1")])),
        ),
        // A Mode changes both of these.
        ("system prompt", Box::new(|c| c.system = "Plan.".into())),
        ("tools", Box::new(|c| c.tools.clear())),
    ];
    for (name, change) in changes {
        let mut chat = Chat::new();
        chat.exchange("hello", "hi").await;
        change(&mut chat);
        chat.exchange("more", "sure").await;

        let starts = chat.claude.starts();
        assert_eq!(starts.len(), 2, "{name}");
        let replayed = starts[1].only_text();
        assert!(replayed.contains("<miso_history>"), "{name}: {replayed}");
        assert!(replayed.contains("hello") && replayed.ends_with("more"));
        chat.exchange("again", "yes").await;
        assert_eq!(chat.start_count(), 2, "{name}: the new process is kept");
    }
}

#[tokio::test]
async fn two_sessions_at_once_do_not_mix() {
    let provider = Arc::new(ClaudeAgentProvider::new(true));
    let mut one = Chat::on(provider.clone());
    let mut two = Chat::on(provider);
    one.ask_to_read().await;
    two.ask_to_read().await;
    for (chat, output) in [(&mut one, "first"), (&mut two, "second")] {
        chat.read("toolu_1", output);
        chat.claude.reply(says(output));
    }
    let (first, second) = tokio::join!(one.call(), two.call());
    assert_eq!((first, second), (said("first"), said("second")));

    for (chat, output) in [(&one, "first"), (&two, "second")] {
        let [start] = chat.claude.starts().try_into().ok().unwrap();
        assert_eq!(start.given, [text("look"), answer("toolu_1", output)]);
    }
}

#[tokio::test]
async fn a_missing_claude_says_to_install_claude_code() {
    let mut chat = Chat::new();
    chat.scope.env = ClientEnv::from_vars([("PATH", "/nonexistent")]);
    chat.user("hello");
    let events = chat.call().await;
    assert!(
        matches!(&events[..], [ProviderEvent::Error(ProviderError::Configuration(hint))]
            if hint.contains("install Claude Code")),
        "{events:?}"
    );
}

#[tokio::test]
async fn a_failed_start_is_an_error_at_once() {
    let mut chat = Chat::new();
    chat.scope.env = chat.claude.env(&[("FAKE_LOGGED_OUT", "1")]);
    chat.user("hello");
    let events = chat.call().await;
    assert!(
        matches!(
            events[..],
            [ProviderEvent::Error(ProviderError::Credential(_))]
        ),
        "{events:?}"
    );
    assert_eq!(chat.start_count(), 1);
}

#[tokio::test]
async fn a_process_that_died_between_calls_is_replaced_once() {
    let mut chat = Chat::new();
    let asked = calls(&[("toolu_1", "read", path())]);
    chat.claude.reply(then_dies(asked));
    chat.user("look");
    assert_eq!(chat.call().await, called(&["toolu_1"]));
    chat.read("toolu_1", "one");
    chat.claude.reply(says("seen"));
    assert_eq!(chat.call().await, said("seen"));

    let starts = chat.claude.starts();
    assert_eq!(starts.len(), 2);
    assert!(starts[1].only_text().contains("<tool_result>"));
}

#[tokio::test]
async fn a_replacement_that_dies_too_is_an_error() {
    let mut chat = Chat::new();
    chat.claude.reply(then_dies(says("hi")));
    chat.user("hello");
    assert_eq!(chat.call().await, said("hi"));
    chat.assistant("hi");
    chat.user("more");
    chat.claude.reply(then_dies(Vec::new()));

    let events = chat.call().await;
    assert!(
        matches!(
            events[..],
            [ProviderEvent::Error(ProviderError::Network { .. })]
        ),
        "{events:?}"
    );
    assert_eq!(chat.start_count(), 2);
}

#[tokio::test]
async fn a_call_claude_code_gave_up_on_is_replayed_with_its_result() {
    let mut chat = Chat::new();
    chat.claude
        .reply(calls_and_gives_up("toolu_1", "read", path()));
    chat.user("look");
    assert_eq!(chat.call().await, called(&["toolu_1"]));
    chat.read("toolu_1", "at last");
    chat.claude.reply(says("seen"));
    assert_eq!(chat.call().await, said("seen"));

    let starts = chat.claude.starts();
    assert_eq!(starts.len(), 2);
    assert!(starts[1].only_text().contains("at last"));
}

#[tokio::test]
async fn a_failure_after_the_reply_began_is_an_error_and_is_not_retried() {
    let mut chat = Chat::new();
    chat.exchange("hello", "hi").await;
    chat.user("more");
    let mut partial = says("half");
    partial.truncate(3);
    chat.claude.reply(then_dies(partial));

    let events = chat.call().await;
    assert!(
        matches!(&events[..], [ProviderEvent::TextDelta(half), ProviderEvent::Error(_)]
            if half == "half"),
        "{events:?}"
    );
    assert_eq!(chat.start_count(), 1);

    chat.claude.reply(says("whole"));
    assert_eq!(chat.call().await, said("whole"));
    assert_eq!(chat.start_count(), 2);
}

/// The pool builds the provider as the Daemon does: seeded with another one, `claude-agent` on demand.
async fn claude_from_a_pool(claude_code_prompt: bool) -> (ProviderPool, Arc<ActiveProvider>) {
    let seeded = ActiveProvider::OpenAi(OpenAiProvider::for_api_key("key".into()).unwrap());
    let pool = ProviderPool::new("openai", Arc::new(seeded), "unused".into())
        .with_claude_code_prompt(claude_code_prompt);
    let claude = pool.get("claude-agent").await.unwrap();
    (pool, claude)
}

#[tokio::test]
async fn the_pool_gives_claude_agent_the_configured_prompt_and_always_says_it_runs_in_miso() {
    for (claude_code_prompt, field) in [(true, "appendSystemPrompt"), (false, "systemPrompt")] {
        let (_pool, claude) = claude_from_a_pool(claude_code_prompt).await;
        let mut chat = Chat::on(claude);
        chat.exchange("hello", "hi").await;

        let request = chat.claude.starts()[0].handshake["request"].take();
        let prompt = match field {
            "systemPrompt" => &request[field][0],
            _ => &request[field],
        };
        let prompt = prompt.as_str().expect(field);
        assert!(
            prompt.contains("running in Miso through Claude Code"),
            "{prompt}"
        );
    }
}

#[tokio::test]
async fn two_roots_share_the_pools_instance_and_it_hears_when_a_session_ends() {
    let (pool, claude) = claude_from_a_pool(true).await;
    assert!(Arc::ptr_eq(
        &claude,
        &pool.get("claude-agent").await.unwrap()
    ));

    let mut chat = Chat::on(claude);
    chat.exchange("hello", "hi").await;
    chat.provider.end_session(chat.scope.session_id);
    chat.exchange("more", "sure").await;
    // The process went with its Session, so the next call replays to a new one.
    assert_eq!(chat.start_count(), 2);
}
