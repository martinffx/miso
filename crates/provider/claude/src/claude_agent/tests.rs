//! `ClaudeAgentProvider` through `trait Provider`, on a scripted `claude`.

use super::fake_claude::{
    FakeClaude, Given, calls, calls_and_carries_on, calls_and_gives_up, refused, says, says_to,
    then_dies,
};
use super::*;
use futures::StreamExt;
use miso_core::config::ModelId;
use miso_core::project::ClientEnv;
use miso_core::projection::{PromptTurn, prompt_turns_for_pending_call};
use miso_core::prompt::SystemContext;
use miso_core::provider::types::{ProviderError, StopReason};
use miso_core::spawn_lock::spawn_lock;
use miso_core::tool::{ToolDefinition, ToolEligibility, ToolScope};
use miso_core::types::{
    AssistantTurn, Effort, Item, Session, ToolItem, ToolItemOrigin, ToolItemStatus, Turn,
    TurnStatus,
};
use serde_json::json;
use std::rc::Rc;
use std::time::Duration;

/// A `PATH` holding an executable `claude`, or an empty one.
fn path_with_claude(installed: bool) -> (tempfile::TempDir, String) {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    if installed {
        let claude = dir.path().join("claude");
        std::fs::write(&claude, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = dir.path().display().to_string();
    (dir, path)
}

#[test]
fn claude_agent_status_follows_the_injected_path() {
    let status = |path: &str| {
        let path = path.to_owned();
        credential_status(move |key| (key == "PATH").then(|| path.clone()))
    };
    let (_found, with_claude) = path_with_claude(true);
    let (_empty, without) = path_with_claude(false);

    assert_eq!(status(&with_claude), CredentialStatus::Available);
    assert_eq!(
        status(&without),
        CredentialStatus::Missing {
            hint: "`claude` not found on the Daemon's PATH; install Claude Code".into()
        }
    );
    let unset = credential_status(|_| None);
    assert!(matches!(unset, CredentialStatus::Missing { .. }));
}

mod lifetime;

/// One Session on a provider, as the Agent loop calls it.
struct Chat<P = ClaudeAgentProvider> {
    claude: Rc<FakeClaude>,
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
        Self::with(provider, Rc::new(FakeClaude::new()))
    }

    /// Another Session of the same provider, served by the same scripted `claude` (a child of a
    /// root, as the Host runs them).
    fn alongside(&self) -> Self {
        Self::with(self.provider.clone(), self.claude.clone())
    }

    fn with(provider: Arc<P>, claude: Rc<FakeClaude>) -> Self {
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
            [ProviderEvent::Error(ProviderError::Internal(_))]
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

/// Claude Code did not run the tool and carried on by itself: the reply to the first text ends
/// with its own `result`, and the text sent with the results gets a `result` of its own after it.
#[tokio::test]
async fn a_result_that_answers_only_an_older_text_does_not_end_the_call() {
    let mut chat = Chat::new();
    chat.claude.reply(calls_and_carries_on(
        "toolu_1",
        "read",
        path(),
        "carried on",
    ));
    chat.user("look");
    assert_eq!(chat.call().await, called(&["toolu_1"]));

    chat.read("toolu_1", "unused");
    chat.user("and hurry");
    chat.claude.reply(says_to("sure", &[2]));
    let events = chat.call().await;
    let reply = [ProviderEvent::TextDelta("carried on".into())];
    assert_eq!(events, [&reply[..], &said("sure")].concat());

    // The next reply is to the next message, not to this one.
    chat.assistant("carried onsure");
    chat.claude.reply(says_to("again", &[3]));
    chat.user("more");
    assert_eq!(chat.call().await, said("again"));
    let [start] = chat.claude.starts().try_into().ok().unwrap();
    assert_eq!(start.given, [text("look"), text("and hurry"), text("more")]);
}

/// The resumed turn goes on to a tool call that does run: the first call is not answered by Claude
/// Code, the second is. Each call of the Session ends where it did, and the last reads to its result.
#[tokio::test]
async fn a_resumed_turn_that_goes_on_to_a_tool_is_answered_by_the_end() {
    let mut chat = Chat::new();
    let mut reply = refused("toolu_1", "mcp__miso__read", path());
    reply.extend(calls(&[("toolu_2", "read", path())]));
    chat.claude.reply(reply);
    chat.user("look");
    assert_eq!(chat.call().await, called(&["toolu_1"]));

    chat.read("toolu_1", "unused");
    chat.user("and hurry");
    assert_eq!(chat.call().await, called(&["toolu_2"]));

    chat.read("toolu_2", "two");
    chat.claude.reply(says_to("seen", &[1, 2]));
    assert_eq!(chat.call().await, said("seen"));

    chat.assistant("seen");
    chat.claude.reply(says_to("more", &[3]));
    chat.user("again");
    assert_eq!(chat.call().await, said("more"));
    assert_eq!(chat.start_count(), 1);
}

#[tokio::test]
async fn a_result_naming_no_texts_ends_the_call() {
    let mut chat = Chat::new();
    chat.exchange("hello", "hi").await;
    chat.assistant("hi");
    chat.user("more");
    chat.claude.reply(says_to("sure", &[]));
    assert_eq!(chat.call().await, said("sure"));
}

#[tokio::test]
async fn a_replacement_process_waits_for_the_text_it_was_replayed() {
    let mut chat = Chat::new();
    chat.ask_to_read().await;
    chat.claude.reply(then_dies(Vec::new()));
    chat.read("toolu_1", "one");
    // The first answer names a text the replacement was never given.
    let mut reply = says_to("old", &[9]);
    reply.extend(says_to("seen", &[1]));
    chat.claude.reply(reply);
    let events = chat.call().await;
    let old = [ProviderEvent::TextDelta("old".into())];
    assert_eq!(events, [&old[..], &said("seen")].concat());
    assert_eq!(chat.start_count(), 2);
}

/// Two Sessions share one scripted `claude`, whose replies are played in turn across all its
/// processes: each must be played to exactly one of them, however the two interleave.
#[tokio::test]
async fn two_processes_of_one_scripted_claude_never_play_the_same_reply() {
    const ROUNDS: usize = 40;
    let mut root = Chat::new();
    let mut child = root.alongside();
    for n in 0..2 * ROUNDS {
        root.claude.reply(says(&format!("r{n}")));
    }
    let mut played = Vec::new();
    for round in 0..ROUNDS {
        root.user(&format!("root {round}"));
        child.user(&format!("child {round}"));
        let (one, two) = tokio::join!(root.call(), child.call());
        for (chat, events) in [(&mut root, one), (&mut child, two)] {
            let [ProviderEvent::TextDelta(reply), DONE] = &events[..] else {
                panic!("{events:?}")
            };
            chat.assistant(reply);
            played.push(reply.clone());
        }
    }
    played.sort();
    let mut every: Vec<_> = (0..2 * ROUNDS).map(|n| format!("r{n}")).collect();
    every.sort();
    assert_eq!(played, every);
}

#[tokio::test]
async fn a_call_interrupted_by_a_restart_is_replayed_and_then_matches() {
    let interrupted = Item::Tool(
        ToolItem::fixture(
            "read",
            PATH,
            ToolItemStatus::Interrupted,
            Some(miso_core::tool::ToolResult::InterruptedByRestart),
        )
        .with_origin(ToolItemOrigin::provider("toolu_1", "toolu_1")),
    );
    let projected = |status| {
        let turn = AssistantTurn::for_test(
            status,
            std::time::SystemTime::UNIX_EPOCH.into(),
            vec![interrupted.clone()],
        );
        prompt_turns_for_pending_call(&Session::with_turns_for_test(vec![Turn::Assistant(turn)]))
    };
    let mut chat = Chat::new();
    chat.turns = projected(TurnStatus::AwaitingToolResponse);
    chat.claude.reply(says("checking"));
    assert_eq!(chat.call().await, said("checking"));

    // A later steer ends the turn. The call still projects the same, so the process matches.
    chat.turns = projected(TurnStatus::Interrupted);
    chat.assistant("checking");
    chat.exchange("more", "sure").await;

    let [start] = chat.claude.starts().try_into().ok().unwrap();
    let [Given::Text(replayed), more] = start.given.as_slice() else {
        panic!("{:?}", start.given);
    };
    assert!(replayed.contains("<tool_call>"), "{replayed}");
    assert!(
        replayed.contains(
            "Interrupted by a restart of Miso. It may have partially run. \
             Check the current state before repeating it."
        ),
        "{replayed}"
    );
    assert_eq!(*more, text("more"));
}

#[tokio::test]
async fn a_claude_start_waits_for_the_shared_spawn_lock() {
    // The first run of the scripted `claude` can outlast the short wait below on macOS.
    Chat::new().exchange("hi", "hello").await;
    let other_spawn = spawn_lock();
    let (finished, done) = std::sync::mpsc::channel();
    let call = std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(Chat::new().exchange("hi", "hello"));
        finished.send(()).unwrap();
    });

    assert!(done.recv_timeout(Duration::from_millis(200)).is_err());
    drop(other_spawn);
    assert_eq!(done.recv_timeout(Duration::from_secs(10)), Ok(()));
    call.join().unwrap();
}
