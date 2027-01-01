//! Drives the real Agent loop, with its real tools, against a provider the test plays by hand:
//! every projection here is what the loop sends a provider. `Chat` uses the module the way
//! `ClaudeAgentProvider` does.

use miso_agent::Command;
use miso_agent::{LoopConfig, run_agent_loop};
use miso_core::config::ToolLimits;
use miso_core::projection::{PromptProjection, PromptTurn};
use miso_core::protocol::{Action, AgentError};
use miso_core::provider::trait_def::Provider;
use miso_core::provider::types::ProviderEvent;
use miso_core::provider::types::{CallScope, ProviderReasoningItem, StopReason};
use miso_core::skills::SkillCatalog;
use miso_core::types::{CallSettings, Item, Session, ToolItemStatus, TurnStatus, UserTurnStatus};
use miso_provider_claude::{CONTINUE, Next, Seen, replay};
use miso_session::SessionStore;
use miso_session::{FeedHandle, Start};
use miso_session::{LiveSession, StartupSessionMode};
use miso_tools::workspace_tools;
use serde_json::{Value, json};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use uuid::Uuid;

mod matching;
mod replaying;
mod stopping;

const PATIENCE: Duration = Duration::from_secs(10);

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

/// What the process was given for one Provider Call.
#[derive(Debug, PartialEq)]
enum Did {
    Answered(Vec<(String, String)>, Option<String>),
    Sent(String),
    Rebuilt(String),
}

impl Did {
    fn answered(self) -> (Vec<(String, String)>, Option<String>) {
        match self {
            Did::Answered(results, text) => (results, text),
            other => panic!("not an answer: {other:?}"),
        }
    }

    fn sent(self) -> String {
        match self {
            Did::Sent(text) => text,
            other => panic!("not a send: {other:?}"),
        }
    }

    fn rebuilt(self) -> String {
        match self {
            Did::Rebuilt(text) => text,
            other => panic!("not a rebuild: {other:?}"),
        }
    }
}

struct Chat {
    workspace: tempfile::TempDir,
    store: Arc<tempfile::TempDir>,
    run: tokio::task::JoinHandle<Result<Session, AgentError>>,
    session_id: Uuid,
    feed: FeedHandle,
    commands: mpsc::UnboundedSender<Command>,
    calls: mpsc::UnboundedReceiver<(PromptProjection, Events)>,
    /// The process: `None` before the first call.
    seen: Option<Seen>,
    /// The latest call.
    projection: Option<PromptProjection>,
    events: Option<Events>,
}

impl Chat {
    /// A workspace with `notes.txt` and the skill `review`.
    fn start() -> Self {
        let workspace = tempfile::tempdir().unwrap();
        std::fs::write(workspace.path().join("notes.txt"), "remember the milk").unwrap();
        let skill = workspace.path().join(".agents/skills/review");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(
            skill.join("SKILL.md"),
            "---\nname: review\ndescription: Reviews\n---\nREVIEW BODY",
        )
        .unwrap();
        Self::open(
            workspace,
            Arc::new(tempfile::tempdir().unwrap()),
            StartupSessionMode::New,
        )
    }

    fn open(
        workspace: tempfile::TempDir,
        dir: Arc<tempfile::TempDir>,
        mode: StartupSessionMode,
    ) -> Self {
        let limits = ToolLimits::default();
        let skills = Arc::new(SkillCatalog::discover(
            None,
            workspace.path(),
            None,
            &limits,
        ));
        let registry = workspace_tools(
            workspace.path().canonicalize().unwrap(),
            "/bin/sh".into(),
            &limits,
            skills.clone(),
        )
        .unwrap();

        let store = SessionStore::for_test_in(&dir);
        let live = LiveSession::start_mode(store, mode).unwrap();
        let (commands, input) = mpsc::unbounded_channel();
        let (provider, calls) = mpsc::unbounded_channel();
        let (session_id, feed) = (live.session().id(), live.feed_handle());
        let run = tokio::spawn(run_agent_loop(LoopConfig {
            skills,
            ..LoopConfig::new(input, ByHand(provider), live, registry)
        }));
        Self {
            workspace,
            store: dir,
            run,
            session_id,
            feed,
            commands,
            calls,
            seen: None,
            projection: None,
            events: None,
        }
    }

    /// The loop dies where it is, and a new one resumes the Session with no process.
    async fn crash_and_resume(self) -> Self {
        self.run.abort();
        let _ = self.run.await;
        let mode = StartupSessionMode::Resume(self.session_id);
        Self::open(self.workspace, self.store, mode)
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

    /// Waits until the Session, as a Client attaching now sees it, satisfies `pred`.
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

    /// Waits until the model's call `id` has completed.
    async fn completed(&self, id: &str) {
        self.until(|session| {
            session
                .turns()
                .iter()
                .filter_map(|turn| turn.as_assistant())
                .flat_map(|turn| turn.items())
                .any(|item| {
                    matches!(&**item, Item::Tool(tool)
                        if tool.call_id() == id && tool.status() == ToolItemStatus::Completed)
                })
        })
        .await;
    }

    /// Cancels the Assistant Turn while a call waits on the user.
    async fn cancel_waiting(&self) {
        let session = self
            .until(|session| {
                session
                    .turns()
                    .iter()
                    .filter_map(|turn| turn.as_assistant())
                    .any(|turn| turn.status() == TurnStatus::AwaitingToolResponse)
            })
            .await;
        self.send(Action::Cancel {
            turn_id: session.current_turn_id(),
        });
        self.until(|session| !session.has_active_assistant_turn())
            .await;
    }

    /// The loop's next Provider Call, and what it makes the process do.
    async fn call(&mut self) -> Did {
        let (projection, events) = tokio::time::timeout(PATIENCE, self.calls.recv())
            .await
            .expect("a Provider Call")
            .expect("the loop runs");
        let next = match self.seen.take() {
            Some(seen) => seen.advance(&projection),
            None => Next::Rebuild,
        };
        let (did, seen) = match next {
            Next::Answer {
                results,
                text,
                seen,
            } => {
                let results = results.into_iter().map(|r| (r.id, r.output)).collect();
                (Did::Answered(results, text), seen)
            }
            Next::Send { text, seen } => (Did::Sent(text), seen),
            Next::Rebuild => {
                let (text, seen) = replay(&projection);
                (Did::Rebuilt(text), seen)
            }
        };
        self.seen = Some(seen);
        self.projection = Some(projection);
        self.events = Some(events);
        did
    }

    /// Claude streams `event`.
    fn emit(&mut self, event: ProviderEvent) {
        self.seen.as_mut().unwrap().record(&event);
        self.elsewhere(event);
    }

    /// Another provider streams `event`: the process never sees it.
    fn elsewhere(&self, event: ProviderEvent) {
        self.events.as_ref().unwrap().send(event).unwrap();
    }

    fn say(&mut self, text: &str) {
        self.emit(ProviderEvent::TextDelta(text.into()));
    }

    fn think(&mut self, summary: &str) {
        self.emit(ProviderEvent::ReasoningStarted { provider_id: None });
        self.emit(ProviderEvent::ReasoningDone(ProviderReasoningItem {
            provider_id: None,
            summaries: vec![summary.into()],
            content: Vec::new(),
            encrypted_content: None,
        }));
    }

    /// Claude calls a tool; returns once the Assistant Turn holds the call.
    async fn use_tool(&mut self, id: &str, name: &str, arguments: &str) {
        for event in tool_call(id, name, arguments) {
            self.emit(event);
        }
        self.until(Session::has_active_assistant_turn).await;
    }

    async fn read_notes(&mut self, id: &str) {
        self.use_tool(id, "read", r#"{"path":"notes.txt"}"#).await;
    }

    fn done(&mut self) {
        self.emit(DONE);
    }

    /// Claude's last words of the turn; returns once the turn is over.
    async fn reply(&mut self, text: &str) {
        self.say(text);
        self.done();
        self.idle().await;
    }

    async fn idle(&self) -> Session {
        self.until(|s| !s.has_submitting_user_turn() && !s.has_active_assistant_turn())
            .await
    }

    /// One whole exchange: the user's text and Claude's reply.
    async fn exchange(&mut self, text: &str, reply: &str) -> Did {
        self.submit(text);
        let did = self.call().await;
        self.reply(reply).await;
        did
    }
}

const DONE: ProviderEvent = ProviderEvent::Done {
    stop_reason: StopReason::EndTurn,
};

fn tool_call(id: &str, name: &str, arguments: &str) -> [ProviderEvent; 2] {
    [
        ProviderEvent::ToolCallStarted {
            item_id: id.into(),
            call_id: id.into(),
            name: name.into(),
        },
        ProviderEvent::ToolCallArgumentsDone {
            item_id: id.into(),
            arguments: arguments.into(),
        },
    ]
}

/// The JSON inside every `<tag>` of `text`.
fn tagged(text: &str, tag: &str) -> Vec<Value> {
    let (open, close) = (format!("<{tag}>"), format!("</{tag}>"));
    text.lines()
        .filter_map(|line| line.strip_prefix(&open)?.strip_suffix(&close))
        .map(|body| serde_json::from_str(body).expect("JSON in a tag"))
        .collect()
}

#[test]
fn progress_nudge_reaches_tool_only_calls_once_with_or_without_a_cached_process() {
    use miso_core::projection::ProgressNudge;
    let start = PromptProjection::new(
        miso_core::prompt::SystemContext::from_prompt_body(""),
        vec![PromptTurn::User {
            content: "build".into(),
        }],
    );
    let (_, mut seen) = replay(&start);
    for event in tool_call("call", "read", "{}") {
        seen.record(&event);
    }
    let mut turns = start.turns().to_vec();
    turns.extend([
        PromptTurn::ToolCall {
            call_id: "call".into(),
            name: "read".into(),
            arguments: "{}".into(),
        },
        PromptTurn::ToolOutput {
            call_id: "call".into(),
            output: "result".into(),
        },
    ]);
    let projection = PromptProjection::new(start.system_context().clone(), turns)
        .with_progress_nudge(ProgressNudge::Rewrites);
    let nudge = projection.runtime_checklist_message().unwrap();
    assert_eq!(replay(&projection).0.matches(&nudge).count(), 1);
    let Next::Answer { results, text, .. } = seen.advance(&projection) else {
        panic!("expected tool results");
    };
    assert_eq!(results[0].output, "result");
    assert_eq!(text, Some(nudge));
}

#[test]
fn the_checklist_follows_the_users_text_only_when_there_is_one() {
    use miso_core::projection::RuntimeContext;
    let projection = PromptProjection::new(
        miso_core::prompt::SystemContext::from_prompt_body(""),
        vec![PromptTurn::User {
            content: "hello".into(),
        }],
    );
    assert_eq!(replay(&projection).0, "hello");
    // A request would be closed after a reply; a History Replay needs no such message.
    let replied = PromptProjection::new(
        miso_core::prompt::SystemContext::from_prompt_body(""),
        vec![PromptTurn::Assistant {
            content: "hi".into(),
        }],
    );
    assert!(!replay(&replied).0.contains("Runtime checklist"));

    let todos = serde_json::from_value(json!([{"content":"ship","status":"todo"}])).unwrap();
    let projection = projection.with_runtime_context(RuntimeContext { todos });
    let checklist = projection.runtime_checklist_message().unwrap();
    assert_eq!(replay(&projection).0, format!("hello\n\n{checklist}"));
}
