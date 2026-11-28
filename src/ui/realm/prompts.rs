//! What is waiting on the user, derived from session snapshots and nothing else.
//!
//! [`waiting_sessions`] is a pure function over the root snapshot and each child snapshot.
//! [`PromptQueue`] is the only local state: the order in which sessions first had something
//! waiting, and the decisions and replies already sent that no snapshot reflects yet.

use std::collections::HashSet;

use crate::agent::protocol::Command;
use crate::agent::types::{ItemId, Session};

/// Which session a prompt belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Owner {
    Root(uuid::Uuid),
    Child(uuid::Uuid),
}

/// One call waiting for the user's decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ApprovalCall {
    pub tool_item_id: ItemId,
    pub request: crate::tool::ApprovalRequest,
}

/// Every call of one session waiting for a decision, in call order.
pub(crate) type WaitingCalls = Vec<ApprovalCall>;

/// A question waiting for the user's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WaitingQuestion {
    pub id: crate::agent::protocol::QuestionId,
    pub request: crate::agent::question::ValidatedQuestionRequest,
}

/// What one session has waiting: its calls first, then each asked question in call order. Never
/// empty: [`waiting_sessions`] only builds one when something waits.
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ItemState {
    Open,
    Sent,
}

/// The session to prompt for, with each item marked [`ItemState::Sent`] or `Open`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PromptHead {
    pub owner: Owner,
    pub calls: Vec<(ApprovalCall, ItemState)>,
    pub questions: Vec<(WaitingQuestion, ItemState)>,
}

impl PromptHead {
    /// The question the prompt shows once the head has no call waiting: the first one still
    /// open, else the first. The head's calls come first.
    pub(crate) fn shown_question(&self) -> Option<&(WaitingQuestion, ItemState)> {
        if !self.calls.is_empty() {
            return None;
        }
        self.questions
            .iter()
            .find(|(_, state)| *state == ItemState::Open)
            .or(self.questions.first())
    }

    /// Whether any of its items already has a decision or reply on its way.
    pub(crate) fn has_sent(&self) -> bool {
        self.calls
            .iter()
            .any(|(_, state)| *state == ItemState::Sent)
            || self
                .questions
                .iter()
                .any(|(_, state)| *state == ItemState::Sent)
    }
}

/// What an interrupt means for the prompt on screen.
#[derive(Debug, PartialEq)]
pub(crate) enum Interrupt {
    /// The key is not the prompt's: it means what the composer's interrupt means.
    NotMine,
    /// The prompt took the key and there is nothing to send.
    Handled,
    /// The key cancels the turn of the prompt's own session.
    Cancel(Command),
    /// The key denies each of these waiting calls of a Subagent Run.
    Deny(Vec<ItemId>),
}

/// What an interrupt does while the approval or question of `head` is on screen. A prompt that
/// has the keyboard but was never `drawn` did not get this key on purpose, so it is not the
/// prompt's. A question is never interrupted: its own Esc declines it.
pub(crate) fn interrupt(head: Option<&PromptHead>, drawn: bool) -> Interrupt {
    let Some(head) = head.filter(|_| drawn) else {
        return Interrupt::NotMine;
    };
    // Every call of a child is already decided and its decisions are on their way: a repeated
    // Esc must neither send them again nor fall through and cancel the root's turn.
    if matches!(head.owner, Owner::Child(_))
        && head.has_sent()
        && !head
            .calls
            .iter()
            .any(|(_, state)| *state == ItemState::Open)
    {
        return Interrupt::Handled;
    }
    if head.calls.is_empty() {
        return Interrupt::NotMine;
    }
    match head.owner {
        Owner::Root(session_id) => Interrupt::Cancel(Command::SessionCommand {
            session_id,
            command: Box::new(Command::Cancel),
        }),
        // A child's prompt: deny every waiting call rather than cancelling the child.
        // Stopping a child remains available only from its own inspector (Ctrl-C there).
        Owner::Child(_) => Interrupt::Deny(
            head.calls
                .iter()
                .filter(|(_, state)| *state == ItemState::Open)
                .map(|(call, _)| call.tool_item_id)
                .collect(),
        ),
    }
}

/// The prompt head and the number of waiting sessions the chip counts, as last applied. It is the
/// cursor of the prompt step: a head equal to it (compared by value) changes nothing on screen.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct AppliedPrompt {
    pub head: Option<PromptHead>,
    pub waiting: usize,
}

/// The prompt queue the Agent Store holds: the sessions in the order they first had something
/// waiting, one overlay of decisions and replies already sent, and the questions the user
/// declined with nobody left to hear it, keyed by item.
///
/// Snapshots say what waits. The overlay only says which of those items the user has already
/// answered, so an entry is dropped as soon as a snapshot stops listing the item or the agent
/// rejects the answer. A generic error clears nothing. A dismissed question stays out of the head
/// until the queue is cleared by a new Session.
#[derive(Debug, Clone, Default)]
pub(crate) struct PromptQueue {
    waiting: Vec<WaitingSession>,
    sent: HashSet<ItemId>,
    dismissed: HashSet<ItemId>,
}

impl PromptQueue {
    /// Takes the latest snapshots' waiting sessions. Sessions keep the order in which they first
    /// waited, including while every one of their items is sent.
    pub(crate) fn observe(&mut self, mut waiting: Vec<WaitingSession>) {
        let listed: HashSet<ItemId> = waiting.iter().flat_map(WaitingSession::item_ids).collect();
        self.sent.retain(|id| listed.contains(id));
        self.dismissed.retain(|id| listed.contains(id));

        let previous = std::mem::take(&mut self.waiting);
        waiting.sort_by_key(|session| {
            previous
                .iter()
                .position(|p| p.owner == session.owner)
                .unwrap_or(usize::MAX)
        });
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

    /// Whether a snapshot lists item `id` as waiting.
    pub(crate) fn lists(&self, id: ItemId) -> bool {
        self.waiting
            .iter()
            .any(|session| session.item_ids().any(|listed| listed == id))
    }

    /// Hides question `id` until a new Session: it was declined and no answer can be heard.
    pub(crate) fn dismiss(&mut self, id: ItemId) {
        self.dismissed.insert(id);
    }

    /// Whether session `session` still has something to show.
    fn shows(&self, session: &WaitingSession) -> bool {
        !session.calls.is_empty()
            || session
                .questions
                .iter()
                .any(|question| !self.dismissed.contains(&question.id.tool_item_id))
    }

    /// How many sessions have something waiting that is not dismissed.
    pub(crate) fn sessions_waiting(&self) -> usize {
        self.waiting
            .iter()
            .filter(|session| self.shows(session))
            .count()
    }

    /// The session to prompt for, or `None` when nothing waits.
    pub(crate) fn head(&self) -> Option<PromptHead> {
        let session = self.waiting.iter().find(|session| self.shows(session))?;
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
                .filter(|question| !self.dismissed.contains(&question.id.tool_item_id))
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
            approval: Some(crate::tool::ApprovalRequest {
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

    #[test]
    fn children_wait_in_launch_order_when_read_from_the_roots_live_state() {
        // Fixed ids that are not in launch order when sorted by value.
        let ids = [0x40_u128, 0x10, 0x30, 0x20].map(uuid::Uuid::from_u128);
        let mut root = Session::default();
        for id in ids {
            let (mut child, _) = waiting_session(1);
            child.set_id_for_test(id);
            root.live_mut().put_child(child);
        }

        let owners: Vec<Owner> =
            waiting_sessions(&root, root.live().children().iter().map(|(_, child)| child))
                .iter()
                .map(|waiting| waiting.owner)
                .collect();

        assert_eq!(owners, ids.map(Owner::Child));
    }

    #[test]
    fn a_child_stops_waiting_once_its_session_no_longer_lists_the_call() {
        let (mut child, ids) = waiting_session(1);
        let mut root = Session::default();
        root.live_mut().put_child(child.clone());
        let waiting = |root: &Session| {
            waiting_sessions(root, root.live().children().iter().map(|(_, c)| c)).len()
        };
        assert_eq!(waiting(&root), 1);

        child.approve_provider_tool(ids[0], Approver::Auto).unwrap();
        root.live_mut().put_child(child);

        assert_eq!(waiting(&root), 0);
    }

    #[test]
    fn a_streaming_turn_has_nothing_waiting() {
        let mut root = Session::default();
        root.start_assistant_turn().unwrap();
        let id = root
            .append_provider_tool_call("fc", "call", "shell", "{}")
            .unwrap();
        root.prepare_provider_tool(id, gate_request()).unwrap();
        assert!(waiting_sessions(&root, []).is_empty());
    }

    #[test]
    fn a_call_approved_by_a_rule_disappears_and_a_late_one_appears() {
        let (mut root, ids) = waiting_session(2);
        let waiting_ids = |root: &Session| -> Vec<ItemId> {
            waiting_sessions(root, [])
                .iter()
                .flat_map(|session| session.calls.iter().map(|call| call.tool_item_id))
                .collect()
        };
        assert_eq!(waiting_ids(&root), ids);
        root.approve_provider_tool(ids[0], Approver::Auto).unwrap();
        assert_eq!(waiting_ids(&root), vec![ids[1]]);
        root.approve_provider_tool(ids[1], Approver::Auto).unwrap();
        assert!(waiting_sessions(&root, []).is_empty());
    }

    #[test]
    fn children_wait_after_the_root() {
        let (root, _) = waiting_session(1);
        let (child, _) = waiting_session(1);
        let owners: Vec<Owner> = waiting_sessions(&root, [&child])
            .iter()
            .map(|session| session.owner)
            .collect();
        assert_eq!(
            owners,
            vec![Owner::Root(root.id()), Owner::Child(child.id())]
        );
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

    fn call(id: ItemId) -> ApprovalCall {
        ApprovalCall {
            tool_item_id: id,
            request: crate::tool::ApprovalRequest {
                shell: None,
                title: "Run shell command".into(),
                details: serde_json::json!({"command": "pwd"}),
            },
        }
    }

    fn calls_head(owner: Owner, calls: Vec<(ItemId, ItemState)>) -> PromptHead {
        PromptHead {
            owner,
            calls: calls
                .into_iter()
                .map(|(id, state)| (call(id), state))
                .collect(),
            questions: Vec::new(),
        }
    }

    #[test]
    fn an_undrawn_prompt_leaves_the_interrupt_to_the_composer() {
        let head = calls_head(
            Owner::Root(uuid::Uuid::new_v4()),
            vec![(uuid::Uuid::new_v4(), ItemState::Open)],
        );
        assert_eq!(interrupt(Some(&head), false), Interrupt::NotMine);
        assert_eq!(interrupt(None, true), Interrupt::NotMine);
    }

    #[test]
    fn a_root_prompt_cancels_the_root_turn_and_a_child_prompt_denies_its_open_calls() {
        let root = uuid::Uuid::new_v4();
        let head = calls_head(
            Owner::Root(root),
            vec![(uuid::Uuid::new_v4(), ItemState::Open)],
        );
        assert_eq!(
            interrupt(Some(&head), true),
            Interrupt::Cancel(Command::SessionCommand {
                session_id: root,
                command: Box::new(Command::Cancel),
            })
        );

        let (open, sent) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
        let head = calls_head(
            Owner::Child(uuid::Uuid::new_v4()),
            vec![(open, ItemState::Open), (sent, ItemState::Sent)],
        );
        assert_eq!(interrupt(Some(&head), true), Interrupt::Deny(vec![open]));
    }

    #[test]
    fn a_child_whose_decisions_are_all_on_their_way_swallows_a_repeated_interrupt() {
        let head = calls_head(
            Owner::Child(uuid::Uuid::new_v4()),
            vec![(uuid::Uuid::new_v4(), ItemState::Sent)],
        );
        assert_eq!(interrupt(Some(&head), true), Interrupt::Handled);
    }

    #[test]
    fn a_question_on_screen_is_not_interrupted() {
        let head = calls_head(Owner::Root(uuid::Uuid::new_v4()), Vec::new());
        assert_eq!(interrupt(Some(&head), true), Interrupt::NotMine);
    }
}
