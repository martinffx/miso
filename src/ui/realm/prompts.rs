//! What is waiting on the user, derived from session snapshots and nothing else.
//!
//! [`prompts`] is a pure function over the root snapshot and each child snapshot.
//! [`PromptOrder`] is the only local state: the order in which owners first had something
//! waiting, and the decisions already sent that no snapshot reflects yet.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::agent::types::{ItemId, Session};

/// Which session a prompt belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Owner {
    Root(uuid::Uuid),
    Child(uuid::Uuid),
}

/// One call waiting for the user's decision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ApprovalCall {
    pub tool_item_id: ItemId,
    pub name: String,
    pub request: crate::tool::ToolApproval,
}

/// The calls of one session waiting for a decision. Never empty: [`prompts`] only builds one
/// when a call is waiting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ApprovalPrompt {
    pub calls: Vec<ApprovalCall>,
}

/// A question waiting for the user's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct QuestionPrompt {
    pub id: crate::agent::protocol::QuestionId,
    pub request: crate::agent::question::ValidatedQuestionRequest,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Prompt {
    Approval(ApprovalPrompt),
    Question(QuestionPrompt),
}

fn approval_prompt(session: &Session) -> Option<ApprovalPrompt> {
    let calls: Vec<ApprovalCall> = session
        .awaiting_approvals()
        .into_iter()
        .filter_map(|tool| {
            Some(ApprovalCall {
                tool_item_id: tool.id(),
                name: tool.name().to_owned(),
                request: tool.approval()?.clone(),
            })
        })
        .collect();
    (!calls.is_empty()).then_some(ApprovalPrompt { calls })
}

fn question_prompt(session: &Session) -> Option<QuestionPrompt> {
    let (tool_item_id, request) = session.asked_question()?;
    Some(QuestionPrompt {
        id: crate::agent::protocol::QuestionId {
            session_id: session.id(),
            tool_item_id,
        },
        request,
    })
}

/// The prompts the snapshots hold: the root's first, then each child's in the order given. A
/// session shows its approvals first and its question once none are left.
pub(crate) fn prompts<'a>(
    root: &Session,
    children: impl IntoIterator<Item = &'a Session>,
) -> Vec<(Owner, Prompt)> {
    std::iter::once((Owner::Root(root.id()), root))
        .chain(
            children
                .into_iter()
                .map(|child| (Owner::Child(child.id()), child)),
        )
        .filter_map(|(owner, session)| {
            approval_prompt(session)
                .map(Prompt::Approval)
                .or_else(|| question_prompt(session).map(Prompt::Question))
                .map(|prompt| (owner, prompt))
        })
        .collect()
}

/// Local presentation state for prompts: owners in the order they first had something waiting,
/// and an overlay hiding decisions already sent until a snapshot reflects them.
#[derive(Debug, Default)]
pub(crate) struct PromptOrder {
    seen: Vec<Owner>,
    in_flight: HashSet<ItemId>,
}

impl PromptOrder {
    pub(crate) fn clear(&mut self) {
        self.seen.clear();
        self.in_flight.clear();
    }

    /// Records that a decision for `id` was sent, so it is not offered again meanwhile.
    pub(crate) fn mark_sent(&mut self, id: ItemId) {
        self.in_flight.insert(id);
    }

    /// Forgets sent decisions, e.g. after the agent reported an error and a call may still wait.
    pub(crate) fn forget_in_flight(&mut self) {
        self.in_flight.clear();
    }

    /// Orders `prompts` by first appearance and hides calls whose decision is in flight. A
    /// question's own reply state is tracked by the question panel, so it passes through.
    pub(crate) fn arrange(&mut self, prompts: Vec<(Owner, Prompt)>) -> Vec<(Owner, Prompt)> {
        let waiting: HashSet<ItemId> = prompts
            .iter()
            .filter_map(|(_, prompt)| match prompt {
                Prompt::Approval(prompt) => Some(prompt),
                Prompt::Question(_) => None,
            })
            .flat_map(|prompt| prompt.calls.iter())
            .map(|call| call.tool_item_id)
            .collect();
        self.in_flight.retain(|id| waiting.contains(id));

        let mut visible: Vec<(Owner, Prompt)> = prompts
            .into_iter()
            .filter_map(|(owner, prompt)| match prompt {
                Prompt::Approval(mut prompt) => {
                    prompt
                        .calls
                        .retain(|call| !self.in_flight.contains(&call.tool_item_id));
                    (!prompt.calls.is_empty()).then_some((owner, Prompt::Approval(prompt)))
                }
                question @ Prompt::Question(_) => Some((owner, question)),
            })
            .collect();

        self.seen
            .retain(|owner| visible.iter().any(|(candidate, _)| candidate == owner));
        for (owner, _) in &visible {
            if !self.seen.contains(owner) {
                self.seen.push(*owner);
            }
        }
        visible.sort_by_key(|(owner, _)| self.seen.iter().position(|seen| seen == owner));
        visible
    }
}

/// Every call of one session waiting for a decision, in call order.
#[allow(dead_code)] // Mounted by the permission adapter (T8).
pub(crate) type WaitingCalls = Vec<ApprovalCall>;

/// A question waiting for the user's answer.
#[allow(dead_code)] // Mounted by the question adapter (T9).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WaitingQuestion {
    pub id: crate::agent::protocol::QuestionId,
    pub request: crate::agent::question::ValidatedQuestionRequest,
}

/// What one session has waiting: its calls first, then each asked question in call order. Never
/// empty: [`waiting_sessions`] only builds one when something waits.
#[allow(dead_code)] // Fed to `PromptQueue` once the model is switched over (T10a).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WaitingSession {
    pub owner: Owner,
    pub calls: WaitingCalls,
    pub questions: Vec<WaitingQuestion>,
}

impl WaitingSession {
    fn item_ids(&self) -> impl Iterator<Item = ItemId> + '_ {
        let calls = self.calls.iter().map(|call| call.tool_item_id);
        let questions = self
            .questions
            .iter()
            .map(|question| question.id.tool_item_id);
        calls.chain(questions)
    }
}

fn waiting_session(owner: Owner, session: &Session) -> Option<WaitingSession> {
    let calls: WaitingCalls = session
        .awaiting_approvals()
        .into_iter()
        .filter_map(|tool| {
            Some(ApprovalCall {
                tool_item_id: tool.id(),
                name: tool.name().to_owned(),
                request: tool.approval()?.clone(),
            })
        })
        .collect();
    let questions: Vec<WaitingQuestion> = session
        .asked_questions()
        .into_iter()
        .map(|(tool_item_id, request)| WaitingQuestion {
            id: crate::agent::protocol::QuestionId {
                session_id: session.id(),
                tool_item_id,
            },
            request,
        })
        .collect();
    (!calls.is_empty() || !questions.is_empty()).then_some(WaitingSession {
        owner,
        calls,
        questions,
    })
}

/// The sessions with something waiting: the root first, then each child in the order given.
#[allow(dead_code)] // Replaces `prompts` when the model is switched over (T10a).
pub(crate) fn waiting_sessions<'a>(
    root: &Session,
    children: impl IntoIterator<Item = &'a Session>,
) -> Vec<WaitingSession> {
    std::iter::once((Owner::Root(root.id()), root))
        .chain(
            children
                .into_iter()
                .map(|child| (Owner::Child(child.id()), child)),
        )
        .filter_map(|(owner, session)| waiting_session(owner, session))
        .collect()
}

/// Whether the user's decision or reply for an item is on its way to the agent.
#[allow(dead_code)] // Read by the adapters to set tab state (T8, T9).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ItemState {
    Open,
    Sent,
}

/// The session to prompt for, with each item marked [`ItemState::Sent`] or `Open`.
#[allow(dead_code)] // Applied to the panel by the model (T10a).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PromptHead {
    pub owner: Owner,
    pub calls: Vec<(ApprovalCall, ItemState)>,
    pub questions: Vec<(WaitingQuestion, ItemState)>,
}

/// Local presentation state for prompts: the sessions in the order they first had something
/// waiting, and one overlay of decisions and replies already sent, keyed by item.
///
/// Snapshots say what waits. The overlay only says which of those items the user has already
/// answered, so an entry is dropped as soon as a snapshot stops listing the item or the agent
/// rejects the answer. A generic error clears nothing.
#[allow(dead_code)] // Replaces `PromptOrder` when the model is switched over (T10a).
#[derive(Debug, Default)]
pub(crate) struct PromptQueue {
    waiting: Vec<WaitingSession>,
    seen: Vec<Owner>,
    sent: HashSet<ItemId>,
}

#[allow(dead_code)] // See `PromptQueue`.
impl PromptQueue {
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    /// Takes the latest snapshots' waiting sessions. Sessions keep the order in which they first
    /// waited, including while every one of their items is sent.
    pub(crate) fn observe(&mut self, mut waiting: Vec<WaitingSession>) {
        let listed: HashSet<ItemId> = waiting.iter().flat_map(WaitingSession::item_ids).collect();
        self.sent.retain(|id| listed.contains(id));

        self.seen
            .retain(|owner| waiting.iter().any(|session| session.owner == *owner));
        for session in &waiting {
            if !self.seen.contains(&session.owner) {
                self.seen.push(session.owner);
            }
        }
        waiting.sort_by_key(|session| self.seen.iter().position(|seen| *seen == session.owner));
        self.waiting = waiting;
    }

    /// Records that the decision or reply for `id` was sent.
    pub(crate) fn mark_sent(&mut self, id: ItemId) {
        self.sent.insert(id);
    }

    /// Reopens `id` after the agent rejected the decision or reply for it.
    pub(crate) fn reject(&mut self, id: ItemId) {
        self.sent.remove(&id);
    }

    /// The session to prompt for, or `None` when nothing waits.
    pub(crate) fn head(&self) -> Option<PromptHead> {
        let session = self.waiting.first()?;
        let state = |id| {
            if self.sent.contains(&id) {
                ItemState::Sent
            } else {
                ItemState::Open
            }
        };
        Some(PromptHead {
            owner: session.owner,
            calls: session
                .calls
                .iter()
                .map(|call| (call.clone(), state(call.tool_item_id)))
                .collect(),
            questions: session
                .questions
                .iter()
                .map(|question| (question.clone(), state(question.id.tool_item_id)))
                .collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::types::Approver;

    fn gate_request() -> crate::tool::GateRequest {
        crate::tool::GateRequest {
            arguments: serde_json::json!({"command": "pwd"}),
            approval: Some(crate::tool::ToolApproval {
                shell: None,
                title: "Run shell command".into(),
                details: serde_json::json!({"command": "pwd"}),
            }),
            exclusive_resource: None,
        }
    }

    /// A session whose response is complete with `calls` calls waiting for approval.
    fn waiting_session(calls: usize) -> (Session, Vec<ItemId>) {
        let mut session = Session::default();
        session.start_assistant_turn().unwrap();
        let ids: Vec<ItemId> = (0..calls)
            .map(|index| {
                let id = session
                    .append_provider_tool_call(
                        format!("fc_{index}"),
                        format!("call_{index}"),
                        "shell",
                        r#"{"command":"pwd"}"#,
                    )
                    .unwrap();
                session.prepare_provider_tool(id, gate_request()).unwrap();
                id
            })
            .collect();
        assert!(session.await_tool_response());
        (session, ids)
    }

    fn call_ids(prompts: &[(Owner, Prompt)]) -> Vec<(Owner, Vec<ItemId>)> {
        prompts
            .iter()
            .map(|(owner, prompt)| match prompt {
                Prompt::Approval(prompt) => (
                    *owner,
                    prompt.calls.iter().map(|call| call.tool_item_id).collect(),
                ),
                Prompt::Question(prompt) => (*owner, vec![prompt.id.tool_item_id]),
            })
            .collect()
    }

    #[test]
    fn a_response_awaiting_approvals_yields_an_approval_prompt() {
        let (root, ids) = waiting_session(2);
        let derived = prompts(&root, []);
        assert_eq!(call_ids(&derived), vec![(Owner::Root(root.id()), ids)]);
    }

    #[test]
    fn a_streaming_turn_yields_no_prompt() {
        let mut root = Session::default();
        root.start_assistant_turn().unwrap();
        let id = root
            .append_provider_tool_call("fc", "call", "shell", "{}")
            .unwrap();
        root.prepare_provider_tool(id, gate_request()).unwrap();
        assert!(prompts(&root, []).is_empty());
    }

    #[test]
    fn a_call_approved_by_a_rule_disappears_and_a_late_one_appears() {
        let (mut root, ids) = waiting_session(2);
        root.approve_provider_tool(ids[0], Approver::Auto).unwrap();
        assert_eq!(
            call_ids(&prompts(&root, [])),
            vec![(Owner::Root(root.id()), vec![ids[1]])]
        );
        root.approve_provider_tool(ids[1], Approver::Auto).unwrap();
        assert!(prompts(&root, []).is_empty());
    }

    #[test]
    fn children_are_prompted_after_the_root() {
        let (root, root_ids) = waiting_session(1);
        let (child, child_ids) = waiting_session(1);
        let derived = prompts(&root, [&child]);
        assert_eq!(
            call_ids(&derived),
            vec![
                (Owner::Root(root.id()), root_ids),
                (Owner::Child(child.id()), child_ids),
            ]
        );
    }

    #[test]
    fn owners_keep_first_seen_order() {
        let (root, root_ids) = waiting_session(1);
        let (child, child_ids) = waiting_session(1);
        let mut order = PromptOrder::default();

        // The child waits first; the root joins later and queues behind it.
        let first = order.arrange(prompts(&Session::default(), [&child]));
        assert_eq!(
            call_ids(&first),
            vec![(Owner::Child(child.id()), child_ids.clone())]
        );
        let both = order.arrange(prompts(&root, [&child]));
        assert_eq!(
            call_ids(&both),
            vec![
                (Owner::Child(child.id()), child_ids),
                (Owner::Root(root.id()), root_ids),
            ]
        );
    }

    #[test]
    fn a_sent_decision_is_hidden_until_a_snapshot_reflects_it() {
        let (mut root, ids) = waiting_session(2);
        let mut order = PromptOrder::default();
        order.mark_sent(ids[0]);

        let hidden = order.arrange(prompts(&root, []));
        assert_eq!(
            call_ids(&hidden),
            vec![(Owner::Root(root.id()), vec![ids[1]])]
        );

        // The snapshot now shows the decision: the overlay entry is dropped.
        root.approve_provider_tool(ids[0], Approver::Manual { note: None })
            .unwrap();
        order.arrange(prompts(&root, []));
        assert!(order.in_flight.is_empty());

        // A rejected decision leaves the call waiting; forgetting offers it again.
        let (waiting, ids) = waiting_session(1);
        order.mark_sent(ids[0]);
        assert!(order.arrange(prompts(&waiting, [])).is_empty());
        order.forget_in_flight();
        assert_eq!(order.arrange(prompts(&waiting, [])).len(), 1);
    }

    const QUESTION_INPUT: &str =
        r#"{"questions":[{"id":"q","question":"Choose?","options":[{"label":"Yes"}]}]}"#;

    /// Appends an asked question call to the session's open turn.
    fn ask(session: &mut Session, index: usize) -> ItemId {
        let id = session
            .append_provider_tool_call(
                format!("fc_q{index}"),
                format!("call_q{index}"),
                "question",
                QUESTION_INPUT,
            )
            .unwrap();
        session.ask_provider_question(id).unwrap();
        id
    }

    /// A session whose response is complete with `questions` asked questions.
    fn asking_session(questions: usize) -> (Session, Vec<ItemId>) {
        let mut session = Session::default();
        session.start_assistant_turn().unwrap();
        let ids = (0..questions).map(|i| ask(&mut session, i)).collect();
        assert!(session.await_tool_response());
        (session, ids)
    }

    /// The head's items as `(id, state)`: calls first, then questions.
    fn head_items(queue: &PromptQueue) -> Option<(Owner, Vec<(ItemId, ItemState)>)> {
        queue.head().map(|head| {
            let items = head
                .calls
                .iter()
                .map(|(call, state)| (call.tool_item_id, *state))
                .chain(
                    head.questions
                        .iter()
                        .map(|(question, state)| (question.id.tool_item_id, *state)),
                )
                .collect();
            (head.owner, items)
        })
    }

    fn observe(queue: &mut PromptQueue, root: &Session, children: &[&Session]) {
        queue.observe(waiting_sessions(root, children.iter().copied()));
    }

    #[test]
    fn a_session_lists_its_approvals_first_then_every_asked_question() {
        let mut root = Session::default();
        root.start_assistant_turn().unwrap();
        let call = root
            .append_provider_tool_call("fc_s", "call_s", "shell", r#"{"command":"pwd"}"#)
            .unwrap();
        root.prepare_provider_tool(call, gate_request()).unwrap();
        let first = ask(&mut root, 0);
        let second = ask(&mut root, 1);
        assert!(root.await_tool_response());
        let mut queue = PromptQueue::default();
        observe(&mut queue, &root, &[]);

        let open = ItemState::Open;
        assert_eq!(
            head_items(&queue),
            Some((
                Owner::Root(root.id()),
                vec![(call, open), (first, open), (second, open)]
            ))
        );
    }

    #[test]
    fn a_sent_id_is_marked_sent_until_a_snapshot_drops_it() {
        let (mut root, ids) = waiting_session(2);
        let mut queue = PromptQueue::default();
        observe(&mut queue, &root, &[]);
        queue.mark_sent(ids[0]);

        assert_eq!(
            head_items(&queue),
            Some((
                Owner::Root(root.id()),
                vec![(ids[0], ItemState::Sent), (ids[1], ItemState::Open)]
            ))
        );

        // The snapshot stops listing the call, so the overlay entry goes with it.
        root.approve_provider_tool(ids[0], Approver::Manual { note: None })
            .unwrap();
        observe(&mut queue, &root, &[]);
        assert_eq!(
            head_items(&queue),
            Some((Owner::Root(root.id()), vec![(ids[1], ItemState::Open)]))
        );
        queue.mark_sent(ids[0]);
        observe(&mut queue, &root, &[]);
        // Marking an id no snapshot lists leaves nothing behind once the next snapshot arrives.
        assert_eq!(
            head_items(&queue),
            Some((Owner::Root(root.id()), vec![(ids[1], ItemState::Open)]))
        );
    }

    #[test]
    fn a_rejection_reopens_only_its_own_id() {
        let (root, ids) = waiting_session(1);
        let (child, child_ids) = waiting_session(1);
        let mut queue = PromptQueue::default();
        observe(&mut queue, &root, &[&child]);
        queue.mark_sent(ids[0]);
        queue.mark_sent(child_ids[0]);

        queue.reject(child_ids[0]);

        // The root's call stays sent; the child's call is open again once the root is done.
        assert_eq!(
            head_items(&queue),
            Some((Owner::Root(root.id()), vec![(ids[0], ItemState::Sent)]))
        );
        observe(&mut queue, &Session::default(), &[&child]);
        assert_eq!(
            head_items(&queue),
            Some((
                Owner::Child(child.id()),
                vec![(child_ids[0], ItemState::Open)]
            ))
        );
    }

    #[test]
    fn a_failed_question_reply_reopens_the_question() {
        let (root, ids) = asking_session(1);
        let mut queue = PromptQueue::default();
        observe(&mut queue, &root, &[]);
        queue.mark_sent(ids[0]);
        assert_eq!(
            head_items(&queue),
            Some((Owner::Root(root.id()), vec![(ids[0], ItemState::Sent)]))
        );

        queue.reject(ids[0]);
        assert_eq!(
            head_items(&queue),
            Some((Owner::Root(root.id()), vec![(ids[0], ItemState::Open)]))
        );
    }

    #[test]
    fn a_session_with_only_sent_items_keeps_its_place_in_the_order() {
        let (root, root_ids) = waiting_session(1);
        let (child, child_ids) = waiting_session(2);
        let mut queue = PromptQueue::default();

        // The child waits first; the root joins later and queues behind it.
        observe(&mut queue, &Session::default(), &[&child]);
        observe(&mut queue, &root, &[&child]);
        queue.mark_sent(child_ids[0]);
        queue.mark_sent(child_ids[1]);

        assert_eq!(
            head_items(&queue),
            Some((
                Owner::Child(child.id()),
                vec![
                    (child_ids[0], ItemState::Sent),
                    (child_ids[1], ItemState::Sent)
                ]
            ))
        );

        // Once the snapshots stop listing the child, the root takes over.
        observe(&mut queue, &root, &[]);
        assert_eq!(
            head_items(&queue),
            Some((Owner::Root(root.id()), vec![(root_ids[0], ItemState::Open)]))
        );
    }

    #[test]
    fn an_unchanged_snapshot_yields_an_equal_head() {
        let (root, ids) = waiting_session(2);
        let mut queue = PromptQueue::default();
        observe(&mut queue, &root, &[]);
        let before = queue.head();

        observe(&mut queue, &root, &[]);
        assert_eq!(queue.head(), before);

        queue.mark_sent(ids[0]);
        assert_ne!(queue.head(), before);
    }

    #[test]
    fn an_empty_queue_has_no_head() {
        let mut queue = PromptQueue::default();
        observe(&mut queue, &Session::default(), &[]);
        assert_eq!(queue.head(), None);
    }
}
