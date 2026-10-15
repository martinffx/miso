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
}
