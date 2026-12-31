//! What ends a Responses and a Chat Completions request, for the projections the real loop makes.
//! Some providers refuse a request that ends with the assistant's text or reasoning, so the
//! checklist message closes one even without todos. Nothing else ends a request with it then.

use miso_agent::Command;
use miso_agent::{LoopConfig, run_agent_loop};
use miso_core::config::ToolLimits;
use miso_core::projection::PromptProjection;
use miso_core::protocol::Action;
use miso_core::provider::trait_def::Provider;
use miso_core::provider::types::CallScope;
use miso_core::provider::types::{ProviderEvent, ProviderReasoningItem, StopReason};
use miso_core::types::CallSettings;
use miso_core::types::{Item, ReasoningItemStatus, Session, UserTurnStatus};
use miso_provider_http::test_support::{chat_body, responses_body};
use miso_session::SessionStore;
use miso_session::{FeedHandle, Start};
use miso_session::{LiveSession, StartupSessionMode};
use miso_tools::workspace_tools;
use serde_json::Value;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use uuid::Uuid;

const PATIENCE: Duration = Duration::from_secs(10);
const DONE: ProviderEvent = ProviderEvent::Done {
    stop_reason: StopReason::EndTurn,
};

type Events = mpsc::UnboundedSender<ProviderEvent>;

/// Hands each Provider Call to the test.
struct ByHand(mpsc::UnboundedSender<(PromptProjection, Events)>);

impl Provider for ByHand {
    async fn stream(
        &self,
        _: &CallScope,
        projection: &PromptProjection,
        _: &CallSettings,
    ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        let (events, mut stream) = mpsc::unbounded_channel();
        let _ = self.0.send((projection.clone(), events));
        Box::pin(futures::stream::poll_fn(move |cx| stream.poll_recv(cx)))
    }
}

struct Loop {
    _dirs: (tempfile::TempDir, Arc<tempfile::TempDir>),
    session_id: Uuid,
    feed: FeedHandle,
    commands: mpsc::UnboundedSender<Command>,
    calls: mpsc::UnboundedReceiver<(PromptProjection, Events)>,
}

/// Both request bodies of one Provider Call, and the sender of its reply.
struct Call {
    responses: Vec<Value>,
    chat: Vec<Value>,
    events: Events,
}

impl Call {
    fn emit(&self, event: ProviderEvent) {
        self.events.send(event).unwrap();
    }

    /// Claude's or another model's finished thought.
    fn think(&self) {
        self.emit(ProviderEvent::ReasoningStarted { provider_id: None });
        self.emit(ProviderEvent::ReasoningDone(ProviderReasoningItem {
            provider_id: Some("rs_1".into()),
            summaries: vec!["a thought".into()],
            content: Vec::new(),
            encrypted_content: Some("encrypted".into()),
        }));
    }

    /// The Responses request ends with the checklist message, straight after the reasoning.
    fn assert_closed_after_reasoning(&self) {
        let [.., before, last] = self.responses.as_slice() else {
            panic!("{:?}", self.responses);
        };
        assert_eq!(before["type"], "reasoning", "{:?}", self.responses);
        assert!(
            last.to_string()
                .contains("from Miso, not a message from the user"),
            "{last}"
        );
    }

    /// Both requests end with the queued message, straight after `before`.
    fn assert_ends_with_two_after(&self, before: &str) {
        for (messages, backend) in [(&self.responses, "responses"), (&self.chat, "chat")] {
            let [.., reply, last] = messages.as_slice() else {
                panic!("{backend}: {messages:?}");
            };
            assert!(reply.to_string().contains(before), "{backend}: {reply}");
            assert_eq!(last["role"], "user", "{backend}: {messages:?}");
            assert!(last.to_string().contains("two"), "{backend}: {last}");
        }
    }

    fn reply(&self, text: &str) {
        self.emit(ProviderEvent::TextDelta(text.into()));
        self.emit(DONE);
    }

    /// Both requests end with the checklist message, straight after the assistant's text.
    fn assert_closed_after_the_reply(&self, reply: &str) {
        for (messages, backend) in [(&self.responses, "responses"), (&self.chat, "chat")] {
            let [.., before, last] = messages.as_slice() else {
                panic!("{backend}: {messages:?}");
            };
            assert_eq!(before["role"], "assistant", "{backend}: {messages:?}");
            assert!(before.to_string().contains(reply), "{backend}: {before}");
            assert_eq!(last["role"], "user", "{backend}: {messages:?}");
            assert!(
                last.to_string()
                    .contains("from Miso, not a message from the user"),
                "{backend}: {last}"
            );
        }
    }
}

impl Loop {
    fn start() -> Self {
        let workspace = tempfile::tempdir().unwrap();
        let state = Arc::new(tempfile::tempdir().unwrap());
        std::fs::write(workspace.path().join("notes.txt"), "remember the milk").unwrap();
        let registry = workspace_tools(
            workspace.path().canonicalize().unwrap(),
            "/bin/sh".into(),
            &ToolLimits::default(),
            Arc::default(),
        )
        .unwrap();
        let store = SessionStore::for_test_in(&state);
        let live = LiveSession::start_mode(store, StartupSessionMode::New).unwrap();
        let (commands, input) = mpsc::unbounded_channel();
        let (provider, calls) = mpsc::unbounded_channel();
        let (session_id, feed) = (live.session().id(), live.feed_handle());
        tokio::spawn(run_agent_loop(LoopConfig::new(
            input,
            ByHand(provider),
            live,
            registry,
        )));
        Self {
            _dirs: (workspace, state),
            session_id,
            feed,
            commands,
            calls,
        }
    }

    fn send(&self, action: Action) {
        self.commands
            .send(Command::request(self.session_id, action))
            .unwrap();
    }

    fn submit(&self, text: &str) {
        self.send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: text.into(),
        });
    }

    fn shell(&self, command: &str) {
        self.send(Action::SubmitShell {
            submission_id: Uuid::new_v4(),
            command: command.into(),
        });
    }

    async fn until(&self, pred: impl Fn(&Session) -> bool) -> Session {
        tokio::time::timeout(PATIENCE, async {
            loop {
                let mut attached = self.feed.attach(None).await.unwrap();
                if let Start::Snapshot { session, .. } = &attached.start
                    && pred(session)
                {
                    return (**session).clone();
                }
                let _ = attached.recv().await;
            }
        })
        .await
        .expect("the Session got there")
    }

    /// Waits until the newest User Turn is prepared but not yet sent.
    async fn queued(&self) {
        self.until(|session| {
            session
                .turns()
                .iter()
                .filter_map(|turn| turn.as_user())
                .next_back()
                .is_some_and(|user| {
                    matches!(
                        user.status(),
                        UserTurnStatus::Ready | UserTurnStatus::Recorded
                    )
                })
        })
        .await;
    }

    async fn call(&mut self) -> Call {
        let (projection, events) = tokio::time::timeout(PATIENCE, self.calls.recv())
            .await
            .expect("a Provider Call")
            .expect("the loop runs");
        let settings = CallSettings::default();
        let responses = responses_body(&projection, &settings);
        let chat = chat_body(&projection, &settings);
        let messages = |body: Value, key: &str| body[key].as_array().unwrap().clone();
        Call {
            responses: messages(responses, "input"),
            chat: messages(chat, "messages"),
            events,
        }
    }
}

#[tokio::test]
async fn a_prompt_sent_before_the_first_event_leaves_a_request_that_ends_with_a_user_message() {
    let mut session = Loop::start();
    session.submit("one");
    let first = session.call().await;
    session.submit("two");
    session.queued().await;
    first.reply("answer one");

    session
        .call()
        .await
        .assert_ends_with_two_after("answer one");
}

#[tokio::test]
async fn a_shell_command_sent_before_the_first_event_leaves_the_same() {
    let mut session = Loop::start();
    session.submit("one");
    let first = session.call().await;
    session.shell("echo hi");
    session.queued().await;
    first.reply("answer one");

    let call = session.call().await;
    let [.., reply, request, output] = call.responses.as_slice() else {
        panic!("{:?}", call.responses);
    };
    assert!(reply.to_string().contains("answer one"), "{reply}");
    assert_eq!(request["type"], "function_call");
    assert_eq!(output["type"], "function_call_output");
    assert!(output.to_string().contains("hi"), "{output}");
    let [.., request, output] = call.chat.as_slice() else {
        panic!("{:?}", call.chat);
    };
    assert!(request.to_string().contains("answer one"), "{request}");
    assert_eq!(request["tool_calls"][0]["function"]["name"], "shell");
    assert_eq!(output["role"], "tool");
}

#[tokio::test]
async fn text_after_a_tool_call_leaves_the_same() {
    let mut session = Loop::start();
    session.submit("go");
    let first = session.call().await;
    first.emit(ProviderEvent::ToolCallStarted {
        item_id: "item".into(),
        call_id: "call".into(),
        name: "read".into(),
    });
    first.emit(ProviderEvent::ToolCallArgumentsDone {
        item_id: "item".into(),
        arguments: r#"{"path":"notes.txt"}"#.into(),
    });
    first.reply("reading it");

    session
        .call()
        .await
        .assert_closed_after_the_reply("reading it");
}

#[tokio::test]
async fn a_reply_stopped_after_a_thought_with_a_prompt_queued_leaves_the_same() {
    let mut session = Loop::start();
    session.submit("one");
    let first = session.call().await;
    session.submit("two");
    session.queued().await;
    first.think();
    let turn_id = session
        .until(|s| {
            s.turns()
                .iter()
                .filter_map(|turn| turn.as_assistant())
                .flat_map(|turn| turn.items())
                .any(|item| {
                    matches!(&**item, Item::Reasoning(reasoning)
                        if reasoning.status() == ReasoningItemStatus::Completed)
                })
        })
        .await
        .current_turn_id();
    session.send(Action::Cancel { turn_id });

    let call = session.call().await;
    let [.., before, last] = call.responses.as_slice() else {
        panic!("{:?}", call.responses);
    };
    assert_eq!(before["type"], "reasoning", "{:?}", call.responses);
    assert_eq!(last["role"], "user", "{:?}", call.responses);
    assert!(last.to_string().contains("two"), "{last}");
}

#[tokio::test]
async fn reasoning_after_a_tool_call_leaves_the_same() {
    let mut session = Loop::start();
    session.submit("go");
    let first = session.call().await;
    first.emit(ProviderEvent::ToolCallStarted {
        item_id: "item".into(),
        call_id: "call".into(),
        name: "read".into(),
    });
    first.emit(ProviderEvent::ToolCallArgumentsDone {
        item_id: "item".into(),
        arguments: r#"{"path":"notes.txt"}"#.into(),
    });
    first.think();
    first.emit(DONE);

    session.call().await.assert_closed_after_reasoning();
}

#[tokio::test]
async fn a_shell_command_after_a_finished_reply_ends_with_its_call_and_output() {
    let mut session = Loop::start();
    session.submit("one");
    let first = session.call().await;
    first.think();
    first.reply("answer one");
    session
        .until(|s| !s.has_submitting_user_turn() && !s.has_active_assistant_turn())
        .await;
    session.shell("echo hi");
    let call = session.call().await;

    let [.., request, output] = call.responses.as_slice() else {
        panic!("{:?}", call.responses);
    };
    assert_eq!(request["type"], "function_call");
    assert_eq!(output["type"], "function_call_output");
    let [.., request, output] = call.chat.as_slice() else {
        panic!("{:?}", call.chat);
    };
    assert_eq!(request["tool_calls"][0]["function"]["name"], "shell");
    assert_eq!(output["role"], "tool");
}
