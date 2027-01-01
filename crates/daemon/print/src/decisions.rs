//! What a run answers to the calls and questions that wait for a person. Pure.

use std::collections::HashSet;

use miso_client::{Replicas, RequestParams};
use miso_core::protocol::{Action, Decision, QuestionId, QuestionResponse};
use miso_core::question::QuestionReply;
use miso_core::types::{ApprovalNote, ItemId};

use crate::ownership::SessionId;

/// Tells the model that a denial is not an objection.
const NOBODY: &str = "nobody is available to approve this call, because miso runs unattended; \
     this is not an objection to it";

/// A denial for each call that waits, except in the Subagents `others`, and a refusal to answer
/// for each set of questions, by the item that waits.
pub(crate) fn decisions(
    replicas: &Replicas,
    others: &HashSet<SessionId>,
) -> Vec<(ItemId, RequestParams)> {
    let waiting = replicas.waiting();
    let denials = waiting
        .approvals()
        .filter(|(session, _, _)| !others.contains(&session.id()))
        .map(|(session, tool, _)| {
            let action = Action::ToolApproval {
                tool_item_id: tool.id(),
                decision: Decision::Deny {
                    note: ApprovalNote::parse(NOBODY).ok(),
                },
            };
            let session_id = session.id();
            (tool.id(), RequestParams { session_id, action })
        });
    let session_id = replicas.root().id();
    let refusals = waiting.questions().into_iter().map(|(tool_item_id, _)| {
        let action = Action::QuestionResponse(QuestionResponse {
            id: QuestionId {
                session_id,
                tool_item_id,
            },
            reply: QuestionReply::Declined {},
        });
        (tool_item_id, RequestParams { session_id, action })
    });
    let withdrawals = waiting
        .external_permissions()
        .filter(|(session, _)| !others.contains(&session.id()))
        .map(|(session, request)| {
            (
                request.id,
                RequestParams {
                    session_id: session.id(),
                    action: Action::ExternalPermission {
                        request_id: request.id,
                        option_id: None,
                    },
                },
            )
        });
    denials.chain(refusals).chain(withdrawals).collect()
}
