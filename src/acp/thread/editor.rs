//! What the thread asks of the editor: a call that waits on the user is a permission request, a
//! set of questions a form. The answers become the decisions and replies the Daemon is sent, if
//! what was asked still waits as it was.

use agent_client_protocol::JsonRpcRequest;
use agent_client_protocol::v1::schema::{ElicitationAction, RequestPermissionOutcome};
use tokio::sync::mpsc;
use uuid::Uuid;

use super::{Forms, Input, Owner};
use crate::acp::convert;
use crate::acp::requests::Kind;
use crate::agent::protocol::{Action, QuestionId, QuestionResponse, RequestId};
use crate::agent::question::{QuestionReply, ValidatedQuestionRequest};
use crate::agent::types::ItemId;

/// What the editor answered.
pub(super) enum Response {
    Permission(RequestPermissionOutcome),
    Form(ElicitationAction),
}

impl Owner {
    /// Asks the editor about each call or set of questions that waits on the user and that it was
    /// not asked about, and withdraws what it was asked about one that no longer waits as it was.
    /// Called after the updates, which share the editor's queue, so it has seen a call before it
    /// is asked.
    pub(super) fn sync_requests(&mut self) {
        let root = self.replicas.root();
        self.requests.withdraw_settled(root);
        let Some(feed) = self.feed.upgrade() else {
            return;
        };
        let approvals: Vec<_> = self
            .requests
            .unasked(root)
            .into_iter()
            .map(|(tool, approval)| {
                let request = convert::approval_request(&self.id, tool, approval);
                let kind = Kind::Approval(Box::new(approval.clone()));
                (tool.id(), kind, request)
            })
            .collect();
        for (item, kind, request) in approvals {
            self.ask(item, kind, request, &feed, |response| {
                Response::Permission(response.outcome)
            });
        }
        for (item, request) in self.requests.unasked_questions(self.replicas.root()) {
            match self.forms {
                Forms::Supported => {
                    let form = convert::question_form(&self.id, item, &request);
                    let kind = Kind::Questions(Box::new(request));
                    self.ask(item, kind, form, &feed, |response| {
                        Response::Form(response.action)
                    });
                }
                Forms::Unsupported => self.leave_or_decline(item, request),
            }
        }
    }

    /// Sends `request` about `item`, which waits as `kind` says. `response` reads what the editor
    /// answers.
    fn ask<R: JsonRpcRequest>(
        &mut self,
        item: ItemId,
        kind: Kind,
        request: R,
        feed: &mpsc::UnboundedSender<Input>,
        response: impl FnOnce(R::Response) -> Response + Send + 'static,
    ) {
        let ticket = Uuid::new_v4();
        let prepared = self.cx.prepare_request(request);
        let handle = prepared.cancellation_handle();
        let feed = feed.clone();
        let sent = prepared.on_receiving_result(async move |result| {
            let answer = result
                .inspect_err(|error| tracing::warn!(%error, "the editor's answer failed"))
                .ok()
                .map(response);
            let _ = feed.send(Input::Answered {
                item,
                ticket,
                answer,
            });
            Ok(())
        });
        match sent {
            Ok(()) => self.requests.asked(item, ticket, kind, handle),
            Err(error) => tracing::warn!(%error, "could not ask the editor"),
        }
    }

    /// An editor with no forms cannot answer. The questions of a turn that the loop took one of
    /// this thread's prompts up in are declined, so that the turn goes on and the model is told.
    /// Any other, such as one a TUI's turn asked and a loaded Session still holds, is left for
    /// whoever shows it: declining it would take the answer from them. Decided once, when the
    /// questions are first seen.
    fn leave_or_decline(&mut self, item: ItemId, request: ValidatedQuestionRequest) {
        if self.prompts.running_ours(self.replicas.root()) {
            let decline = self.question_response(item, QuestionReply::Declined {});
            self.decide(decline);
        }
        self.requests.dealt_with(item, request);
    }

    /// The editor answered request `ticket` about `item`; `None` when its answer failed. What is
    /// sent follows what was asked, if it still waits as it was asked. A failed answer, a
    /// cancelled permission request, an option that was not offered and an action this version
    /// does not know send nothing, so that a Client that may still answer is not cut off. A
    /// request we withdrew comes back cancelled and finds itself gone, so it is ignored.
    pub(super) fn answered(&mut self, item: ItemId, ticket: Uuid, answer: Option<Response>) {
        let Some(kind) = self.requests.answered(self.replicas.root(), item, ticket) else {
            tracing::info!(%item, "ignoring an answer to a request that is gone");
            return;
        };
        let action = match (kind, answer) {
            (Kind::Approval(approval), Some(Response::Permission(outcome))) => {
                convert::approval_decision(&outcome, &approval).map(|decision| {
                    Action::ToolApproval {
                        tool_item_id: item,
                        decision,
                    }
                })
            }
            (Kind::Questions(request), Some(Response::Form(action))) => {
                convert::question_reply(&action, &request)
                    .map(|reply| self.question_response(item, reply))
            }
            _ => None,
        };
        match action {
            Some(action) => self.decide(action),
            None => tracing::info!(%item, "the editor decided nothing"),
        }
    }

    fn question_response(&self, item: ItemId, reply: QuestionReply) -> Action {
        Action::QuestionResponse(QuestionResponse {
            id: QuestionId {
                session_id: self.replicas.root().id(),
                tool_item_id: item,
            },
            reply,
        })
    }

    /// Sends the decision or answer `action`, whose reply is only logged.
    fn decide(&mut self, action: Action) {
        let id = RequestId::new_v4();
        self.requests.deciding(id);
        if !self.send(id, action) {
            tracing::warn!(session = %self.id, "could not send the decision");
        }
    }
}
