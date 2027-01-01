//! Test-only: a real root loop with a scripted provider, whose Feed is read one update at a time,
//! as a Daemon would send it to a Client, and whose requests are the Client's own, with their ids.
//! `acp` tests send both to a thread. A child's Feed is followed from its first line once the root
//! announces it.

use super::harness::turns::CompletingChild;
use super::harness::{LoopHarness, RootOptions};
use crate::command::Command;
use futures::FutureExt;
use miso_client::{Snapshot, Update};
use miso_core::projection::PromptProjection;
use miso_core::protocol::{Action, Reply, ReplySender, RequestId};
use miso_core::provider::trait_def::Provider;
use miso_core::provider::types::{ProviderError, ProviderEvent, StopReason};
use miso_core::tool::{
    ApprovalRequest, ApprovalSubject, GateRequest, Tool, ToolContext, ToolDefinition,
    ToolEligibility, ToolError, ToolOutput, ToolScope,
};
use miso_core::types::{CallSettings, LiveChange};
use miso_session::{Attachment, Start};
use std::collections::VecDeque;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{Notify, oneshot};
use uuid::Uuid;

/// What the scripted root does.
pub enum Scenario {
    /// One reply in text.
    Plain,
    /// A call to a tool that finishes at once, then a reply.
    Tool,
    /// A background Subagent that finishes at once, then the answer to its result.
    Subagent,
    /// As `Subagent`, with the reply that follows the launch held half-written until `release`,
    /// then one reply to the result and to what was queued meanwhile.
    SubagentHeld,
    /// A first reply held half-written until `release`, then a second reply.
    Held,
    /// A first call that sends nothing until `release`, then a reply.
    Stalled,
    /// A call that sends nothing until `release`, then ends with no event at all.
    StalledEmpty,
    /// A first call that sends nothing until `release`, then replies "one"; then a reply "two".
    Pair,
    /// A first reply that fails after it was taken up, once `release`; then a reply "two".
    FailedThenReply,
    /// A reply with an argument delta for a call that never started, which the loop reports as an
    /// error while the stream goes on.
    Noisy,
    /// A stream that ends with no event at all.
    Empty,
    /// A reply cut short: it fails after it was taken up.
    Failing,
    /// A reply cut short: its stream ends with no terminal event.
    Cut,
    /// A call to a tool that waits for the user's approval, then the reply that follows its
    /// answer, or the reply to a prompt that was queued meanwhile.
    Approval,
    /// A call to a tool, held before it ends until `release`, then the reply to a second prompt
    /// that was queued meanwhile: steering interrupts the first turn.
    Steered,
    /// In Plan Mode with a terminal attached: a draft and the request to approve it, then a reply
    /// to the decision.
    Plan,
    /// As `Plan`, with the request held until `release`: a message queued by then withholds the
    /// review, and the call that follows asks again.
    PlanHeld,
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
        _: &miso_core::provider::types::CallScope,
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

/// A call that drafts a plan, then asks for its approval once past `gate`.
fn drafting(gate: Option<Arc<Notify>>) -> Call {
    let mut after = approval_request("request-item");
    after.push(done());
    Call {
        before: tool_call(
            "write-item",
            "plan",
            r#"{"action":"write","topic":"test","markdown":"the plan"}"#,
        ),
        gate,
        after,
    }
}

fn approval_request(item: &str) -> Vec<ProviderEvent> {
    tool_call(item, "plan", r#"{"action":"request_approval"}"#)
}

/// The `plan` tool of a Workspace at `root`.
fn plan_tool(root: &std::path::Path) -> Arc<dyn Tool> {
    miso_tools::workspace_tools(
        root.to_owned(),
        "/bin/sh".into(),
        &Default::default(),
        Default::default(),
    )
    .expect("the workspace tools build")
    .lookup("plan", &serde_json::json!({"action": "read"}), "plan")
    .expect("plan is one of them")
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

/// A tool that waits for the user's approval.
struct Ask(ToolDefinition);

#[async_trait::async_trait]
impl Tool for Ask {
    fn definition(&self) -> &ToolDefinition {
        &self.0
    }

    async fn execute(
        &self,
        arguments: serde_json::Value,
        mut context: ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let approval = ApprovalRequest {
            title: "Ask".into(),
            details: serde_json::json!({}),
            subject: ApprovalSubject::Other,
        };
        let mut request = GateRequest::new(arguments);
        request.approval = Some(approval);
        context.permission(request).await?;
        Ok("asked".into())
    }
}

pub struct LoopFeed {
    harness: LoopHarness,
    gate: Arc<Notify>,
    root: Attachment,
    snapshot: Snapshot,
    children: Vec<(Uuid, Attachment)>,
    queued: VecDeque<(Uuid, Update)>,
    /// The root's Feed closed and `Closed` was sent.
    closed: bool,
    /// The HOME that holds a plan scenario's drafts, and the terminal that can review them.
    plans: Option<(tempfile::TempDir, Arc<()>)>,
}

impl LoopFeed {
    pub fn start(scenario: Scenario) -> Self {
        let gate = Arc::new(Notify::new());
        let mut tools: Vec<Arc<dyn Tool>> = Vec::new();
        let mut plans = None;
        let mut options = RootOptions::default();
        if matches!(scenario, Scenario::Plan | Scenario::PlanHeld) {
            let home = tempfile::tempdir().expect("a temporary HOME");
            tools.push(plan_tool(home.path()));
            options.env = miso_core::project::ClientEnv::from_vars([("HOME", home.path())]);
            plans = Some((home, Arc::new(())));
        }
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
                        "subagent",
                        r#"{"action":"start","description":"inspection","prompt":"look around"}"#,
                    ),
                    gate: None,
                    after: vec![done()],
                },
                reply("launched"),
                reply("the child found nothing"),
            ],
            Scenario::SubagentHeld => vec![
                Call {
                    before: tool_call(
                        "spawn-item",
                        "subagent",
                        r#"{"action":"start","description":"inspection","prompt":"look around"}"#,
                    ),
                    gate: None,
                    after: vec![done()],
                },
                Call {
                    before: vec![ProviderEvent::TextDelta("launched".into())],
                    gate: Some(gate.clone()),
                    after: vec![done()],
                },
                reply("third"),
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
            Scenario::StalledEmpty => vec![Call {
                before: Vec::new(),
                gate: Some(gate.clone()),
                after: Vec::new(),
            }],
            Scenario::Pair => vec![
                Call {
                    before: Vec::new(),
                    gate: Some(gate.clone()),
                    after: vec![ProviderEvent::TextDelta("one".into()), done()],
                },
                reply("two"),
            ],
            Scenario::FailedThenReply => vec![
                Call {
                    before: vec![ProviderEvent::TextDelta("partial".into())],
                    gate: Some(gate.clone()),
                    after: vec![ProviderEvent::Error(ProviderError::Api {
                        message: "overloaded".into(),
                        status_code: Some(503),
                        error_code: None,
                        refusal: None,
                    })],
                },
                reply("two"),
            ],
            Scenario::Noisy => vec![Call {
                before: vec![
                    ProviderEvent::TextDelta("a".into()),
                    ProviderEvent::ToolCallArgumentsDelta {
                        item_id: "never-started".into(),
                        delta: "{}".into(),
                    },
                    ProviderEvent::TextDelta("b".into()),
                ],
                gate: None,
                after: vec![done()],
            }],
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
                    refusal: None,
                })],
            }],
            Scenario::Cut => vec![Call {
                before: vec![ProviderEvent::TextDelta("partial".into())],
                gate: None,
                after: Vec::new(),
            }],
            Scenario::Approval => {
                tools.push(Arc::new(Ask(ToolDefinition {
                    name: "ask".into(),
                    description: "test".into(),
                    parameters: serde_json::json!({"type":"object"}),
                    eligibility: ToolEligibility::AllModes,
                    scope: ToolScope::AllSessions,
                })));
                vec![
                    Call {
                        before: tool_call("ask-item", "ask", "{}"),
                        gate: None,
                        after: vec![done()],
                    },
                    reply("after the answer"),
                ]
            }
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
            Scenario::Plan => vec![drafting(None), reply("after the decision")],
            Scenario::PlanHeld => vec![
                drafting(Some(gate.clone())),
                Call {
                    before: approval_request("again-item"),
                    gate: None,
                    after: vec![done()],
                },
                reply("after the decision"),
            ],
        };
        let provider = Scripted(Mutex::new(calls.into()));
        let harness =
            LoopHarness::root_with_options(provider, Arc::new(CompletingChild), tools, options);
        if let Some((_, terminal)) = &plans {
            harness.send_command(Command::PlanReviews(Arc::downgrade(terminal)));
        }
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
            context_breakdown: None,
            subagents: Vec::new(),
            mcp: None,
            project_servers: None,
            sandbox: None,
            provider_pause: None,
        };
        Self {
            harness,
            gate,
            root,
            snapshot,
            children: Vec::new(),
            queued: VecDeque::new(),
            closed: false,
            plans,
        }
    }

    /// Sends the terminal's Approve with a clean context of review `review_id`, and accepts the
    /// build as the Code Session would.
    pub fn build_fresh(&self, review_id: Uuid) {
        assert!(self.plans.is_some(), "a plan scenario");
        let (reply, _) = ReplySender::channel();
        let (destination, mut builds) = tokio::sync::mpsc::channel::<(_, ReplySender)>(1);
        self.harness.send_command(Command::BuildFresh {
            request_id: Uuid::new_v4(),
            session_id: self.harness.id,
            review_id,
            reply,
            destination,
            note: None,
        });
        tokio::spawn(async move {
            if let Some((_, accepted)) = builds.recv().await {
                accepted.send(Reply::Accepted {
                    seqs: 1..=1,
                    outcome: None,
                });
            }
        });
    }

    /// The root as of the start, as a Client attaching then would be sent it.
    pub fn snapshot(&self) -> Snapshot {
        self.snapshot.clone()
    }

    /// Sends `action` to the root as request `request_id`, as a Server does for a Client, and
    /// returns the reply.
    pub fn request(&self, request_id: RequestId, action: Action) -> oneshot::Receiver<Reply> {
        let (reply, receiver) = ReplySender::channel();
        self.harness.send_command(Command::Request {
            request_id,
            session_id: self.harness.id,
            reply,
            action,
        });
        receiver
    }

    /// Lets a held or stalled call go on.
    pub fn release(&self) {
        self.gate.notify_one();
    }

    /// The next update of the root's Feed or a child's, and the id of the Session it is of, if one
    /// comes within `wait`. Children's updates come first, so a child's last line is sent before the
    /// root's next change. A root whose Feed closed is sent `Closed`, as a Server sends it, once.
    pub async fn next_within(&mut self, wait: Duration) -> Option<(Uuid, Update)> {
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            if let Some(next) = self.queued.pop_front() {
                return Some(next);
            }
            if let Some(next) = self.poll().await {
                return Some(next);
            }
            if tokio::time::Instant::now() >= deadline {
                return None;
            }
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
        if self.closed {
            return None;
        }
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
            Ok(None) => {
                self.closed = true;
                Some((root, Update::Closed))
            }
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
