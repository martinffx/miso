//! Test-only: a real root loop with a scripted provider, whose Feed is read one update at a time,
//! as a Daemon would send it to a Client. `acp` tests fold it step by step. A child's Feed is
//! followed from its first line once the root announces it.

use super::harness::LoopHarness;
use super::root_subagent_tests::CompletingChild;
use crate::agent::live_session::attach::{Attachment, Start};
use crate::agent::projection::PromptProjection;
use crate::agent::protocol::{Action, Command, Reply, ReplySender};
use crate::agent::types::{CallSettings, LiveChange, TurnId};
use crate::protocol::{Snapshot, Update};
use crate::provider::trait_def::Provider;
use crate::provider::types::{ProviderError, ProviderEvent, StopReason};
use crate::tool::{
    GateRequest, Tool, ToolContext, ToolDefinition, ToolEligibility, ToolError, ToolOutput,
    ToolScope,
};
use futures::FutureExt;
use std::collections::VecDeque;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{Notify, oneshot};
use uuid::Uuid;

/// What the scripted root does.
pub(crate) enum Scenario {
    /// One reply in text.
    Plain,
    /// A call to a tool that finishes at once, then a reply.
    Tool,
    /// A background Subagent that finishes at once, then the answer to its result.
    Subagent,
    /// A first reply held half-written until `release`, then a second reply.
    Held,
    /// A first call that sends nothing until `release`, then a reply.
    Stalled,
    /// A stream that ends with no event at all.
    Empty,
    /// A reply cut short: it fails after it was taken up.
    Failing,
    /// A reply cut short: its stream ends with no terminal event.
    Cut,
    /// A call to a tool, held before it ends until `release`, then the reply to a second prompt
    /// that was queued meanwhile: steering interrupts the first turn.
    Steered,
}

/// One provider call: events, then the gate if there is one, then the rest.
struct Call {
    before: Vec<ProviderEvent>,
    gate: Option<Arc<Notify>>,
    after: Vec<ProviderEvent>,
}

struct Scripted(Mutex<VecDeque<Call>>);

impl Provider for Scripted {
    async fn stream(
        &self,
        _: Uuid,
        _: &PromptProjection,
        _: &CallSettings,
    ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        let call = self.0.lock().unwrap().pop_front();
        Box::pin(async_stream::stream! {
            let Some(Call { before, gate, after }) = call else {
                futures::future::pending::<()>().await;
                return;
            };
            for event in before {
                yield event;
            }
            if let Some(gate) = gate {
                gate.notified().await;
            }
            for event in after {
                yield event;
            }
        })
    }
}

fn reply(text: &str) -> Call {
    Call {
        before: vec![ProviderEvent::TextDelta(text.into())],
        gate: None,
        after: vec![done()],
    }
}

fn tool_call(item: &str, name: &str, arguments: &str) -> Vec<ProviderEvent> {
    vec![
        ProviderEvent::ToolCallStarted {
            item_id: item.into(),
            call_id: format!("call-{item}"),
            name: name.into(),
        },
        ProviderEvent::ToolCallArgumentsDone {
            item_id: item.into(),
            arguments: arguments.into(),
        },
    ]
}

fn done() -> ProviderEvent {
    ProviderEvent::Done {
        stop_reason: StopReason::EndTurn,
    }
}

/// A tool that finishes at once.
struct Note(ToolDefinition);

#[async_trait::async_trait]
impl Tool for Note {
    fn definition(&self) -> &ToolDefinition {
        &self.0
    }

    async fn execute(
        &self,
        arguments: serde_json::Value,
        mut context: ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        context.permission(GateRequest::new(arguments)).await?;
        Ok("noted".into())
    }
}

pub(crate) struct LoopFeed {
    harness: LoopHarness,
    gate: Arc<Notify>,
    root: Attachment,
    snapshot: Snapshot,
    children: Vec<(Uuid, Attachment)>,
    queued: VecDeque<(Uuid, Update)>,
}

impl LoopFeed {
    pub(crate) fn start(scenario: Scenario) -> Self {
        let gate = Arc::new(Notify::new());
        let mut tools: Vec<Arc<dyn Tool>> = Vec::new();
        let calls = match scenario {
            Scenario::Plain => vec![reply("hello")],
            Scenario::Tool => {
                tools.push(Arc::new(Note(ToolDefinition {
                    name: "note".into(),
                    description: "test".into(),
                    parameters: serde_json::json!({"type":"object"}),
                    eligibility: ToolEligibility::AllModes,
                    scope: ToolScope::AllSessions,
                })));
                vec![
                    Call {
                        before: tool_call("note-item", "note", "{}"),
                        gate: None,
                        after: vec![done()],
                    },
                    reply("noted it"),
                ]
            }
            Scenario::Subagent => vec![
                Call {
                    before: tool_call(
                        "spawn-item",
                        "spawn_agent",
                        r#"{"description":"inspection","prompt":"look around"}"#,
                    ),
                    gate: None,
                    after: vec![done()],
                },
                reply("launched"),
                reply("the child found nothing"),
            ],
            Scenario::Held => vec![
                Call {
                    before: vec![ProviderEvent::TextDelta("first".into())],
                    gate: Some(gate.clone()),
                    after: vec![done()],
                },
                reply("second"),
            ],
            Scenario::Stalled => vec![
                Call {
                    before: Vec::new(),
                    gate: Some(gate.clone()),
                    after: vec![done()],
                },
                reply("hello"),
            ],
            Scenario::Empty => vec![Call {
                before: Vec::new(),
                gate: None,
                after: Vec::new(),
            }],
            Scenario::Failing => vec![Call {
                before: vec![ProviderEvent::TextDelta("partial".into())],
                gate: None,
                after: vec![ProviderEvent::Error(ProviderError::Api {
                    message: "overloaded".into(),
                    status_code: Some(503),
                    error_code: None,
                })],
            }],
            Scenario::Cut => vec![Call {
                before: vec![ProviderEvent::TextDelta("partial".into())],
                gate: None,
                after: Vec::new(),
            }],
            Scenario::Steered => {
                tools.push(Arc::new(Note(ToolDefinition {
                    name: "note".into(),
                    description: "test".into(),
                    parameters: serde_json::json!({"type":"object"}),
                    eligibility: ToolEligibility::AllModes,
                    scope: ToolScope::AllSessions,
                })));
                vec![
                    Call {
                        before: tool_call("note-item", "note", "{}"),
                        gate: Some(gate.clone()),
                        after: vec![done()],
                    },
                    reply("steered"),
                ]
            }
        };
        let provider = Scripted(Mutex::new(calls.into()));
        let harness = LoopHarness::root(provider, Arc::new(CompletingChild), tools);
        let root = harness
            .feed
            .attach(None)
            .now_or_never()
            .expect("attaching for a Snapshot does not wait")
            .expect("the Feed can be attached");
        let Start::Snapshot { seq, session } = &root.start else {
            unreachable!("a Feed attached with no seq starts from a Snapshot");
        };
        let snapshot = Snapshot {
            seq: *seq,
            session: (**session).clone(),
            live: Vec::new(),
            children: Vec::new(),
        };
        Self {
            harness,
            gate,
            root,
            snapshot,
            children: Vec::new(),
            queued: VecDeque::new(),
        }
    }

    /// The root as of the start, as a Client attaching then would be sent it.
    pub(crate) fn snapshot(&self) -> Snapshot {
        self.snapshot.clone()
    }

    /// Submits `text` as a request with a known Request Id, and returns the id and the reply.
    pub(crate) fn submit(&self, text: &str) -> (Uuid, oneshot::Receiver<Reply>) {
        let request_id = Uuid::new_v4();
        let (reply, receiver) = ReplySender::channel();
        self.harness.send_command(Command::Request {
            request_id,
            session_id: self.harness.id,
            reply,
            action: Action::SubmitComposer {
                submission_id: Uuid::new_v4(),
                text: text.into(),
            },
        });
        (request_id, receiver)
    }

    /// Cancels the work, naming `turn_id` as the latest turn the caller has seen.
    pub(crate) fn cancel(&self, turn_id: TurnId) -> (Uuid, oneshot::Receiver<Reply>) {
        let request_id = Uuid::new_v4();
        let (reply, receiver) = ReplySender::channel();
        self.harness.send_command(Command::Request {
            request_id,
            session_id: self.harness.id,
            reply,
            action: Action::Cancel { turn_id },
        });
        (request_id, receiver)
    }

    /// Lets a held or stalled call go on.
    pub(crate) fn release(&self) {
        self.gate.notify_one();
    }

    /// The next update of the root's Feed or a child's, and the id of the Session it is of. Children's
    /// updates come first, so a child's last line is sent before the root's next change.
    pub(crate) async fn next(&mut self) -> (Uuid, Update) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(next) = self.queued.pop_front() {
                return next;
            }
            if let Some(next) = self.poll().await {
                return next;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the Feed sent nothing more"
            );
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }

    async fn poll(&mut self) -> Option<(Uuid, Update)> {
        for index in 0..self.children.len() {
            let (id, attachment) = &mut self.children[index];
            let id = *id;
            match tokio::task::coop::unconstrained(attachment.recv()).now_or_never() {
                Some(Ok(Some(update))) => return Some((id, update.into())),
                Some(Ok(None)) => {
                    self.children.remove(index);
                    return None;
                }
                Some(Err(lagged)) => panic!("a child's Feed lagged: {lagged}"),
                None => {}
            }
        }
        let root = self.snapshot.session.id();
        match tokio::task::coop::unconstrained(self.root.recv()).now_or_never()? {
            Ok(Some(update)) => {
                let update = Update::from(update);
                if let Update::Live {
                    change: LiveChange::ChildStarted { session_id, .. },
                    ..
                } = &update
                {
                    let id = *session_id;
                    self.follow(id).await;
                }
                Some((root, update))
            }
            Ok(None) => panic!("the root's Feed closed"),
            Err(lagged) => panic!("the root's Feed lagged: {lagged}"),
        }
    }

    /// Follows child `id` from its first line, as a Server does.
    async fn follow(&mut self, id: Uuid) {
        let Some(feed) = self.harness.feed.children().get(id) else {
            return;
        };
        let mut attachment = feed
            .attach(Some(0))
            .await
            .unwrap_or_else(|error| panic!("the child's Feed can be attached: {error}"));
        if let Start::Events(lines) =
            std::mem::replace(&mut attachment.start, Start::Events(Vec::new()))
            && !lines.is_empty()
        {
            self.queued.push_back((id, Update::Committed { lines }));
        }
        self.children.push((id, attachment));
    }
}
