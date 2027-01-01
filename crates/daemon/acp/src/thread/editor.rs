//! What the thread asks of the editor: a call that waits on the user is a permission request, a
//! set of questions a form. The answers become the decisions and replies the Daemon is sent, if
//! what was asked still waits as it was.

use agent_client_protocol::JsonRpcRequest;
use tokio::sync::mpsc;
use uuid::Uuid;

use super::{Forms, Input, Owner};
use crate::convert;
use crate::requests::Kind;
use miso_core::protocol::{Action, QuestionId, QuestionResponse, RequestId};
use miso_core::question::{QuestionReply, ValidatedQuestionRequest};
use miso_core::types::ItemId;

impl Owner {
    /// Asks the editor about each call or set of questions that waits on the user and that it was
    /// not asked about, and withdraws what it was asked about one that no longer waits as it was.
    /// Called after the updates, which share the editor's queue, so it has seen a call before it
    /// is asked.
    pub(super) fn sync_requests(&mut self) {
        // Nothing is asked before the call that opened the thread is answered.
        if self.answering.is_some() {
            return;
        }
        let waiting = self.follow.replicas().waiting();
        self.requests.withdraw_settled(&waiting);
        let Some(feed) = self.feed.upgrade() else {
            return;
        };
        let root = self.follow.replicas().root().id();
        let approvals: Vec<_> = self
            .requests
            .unasked(&waiting)
            .into_iter()
            .map(|(session, tool, approval)| {
                let on = self.children.asked_on(&self.id, root, session);
                let request = convert::approval_request(&on, tool, approval);
                let kind = Kind::Approval(Box::new(approval.clone()));
                (session.id(), tool.id(), kind, request)
            })
            .collect();
        let external: Vec<_> = self
            .requests
            .unasked_external(&waiting)
            .into_iter()
            .map(|(session, permission)| {
                let on = self.children.asked_on(&self.id, root, session);
                (
                    session.id(),
                    permission.id,
                    convert::external_request(&on, session, permission),
                )
            })
            .collect();
        let questions = self.requests.unasked_questions(&waiting);
        // The CLI owns even a persistent choice. Its opaque id goes back
        // through the original Session and never becomes a Miso rule.
        for (session, request_id, request) in external {
            use agent_client_protocol::v1::schema::RequestPermissionOutcome;
            self.ask(
                session,
                request_id,
                Kind::External,
                request,
                &feed,
                move |response| {
                    let option_id = match response.outcome {
                        RequestPermissionOutcome::Selected(selected) => {
                            Some(selected.option_id.to_string())
                        }
                        _ => return None,
                    };
                    Some(Action::ExternalPermission {
                        request_id,
                        option_id,
                    })
                },
            );
        }
        for (session, item, kind, request) in approvals {
            let Kind::Approval(approval) = &kind else {
                continue;
            };
            let approval = approval.clone();
            self.ask(session, item, kind, request, &feed, move |response| {
                let decision = convert::approval_decision(&response.outcome, &approval)?;
                Some(Action::ToolApproval {
                    tool_item_id: item,
                    decision,
                })
            });
        }
        for (item, request) in questions {
            match self.forms {
                Forms::Supported => {
                    let form = convert::question_form(&self.id, item, &request);
                    let kind = Kind::Questions(Box::new(request.clone()));
                    self.ask(root, item, kind, form, &feed, move |response| {
                        let reply = convert::question_reply(&response.action, &request)?;
                        Some(question_response(root, item, reply))
                    });
                }
                Forms::Unsupported => self.leave_or_decline(item, request),
            }
        }
    }

    /// Sends `request` about `item` of Session `session`, which waits as `kind` says. `decide`
    /// turns what the editor answers into the decision or answer to send, if it decides anything.
    fn ask<R: JsonRpcRequest>(
        &mut self,
        session: Uuid,
        item: ItemId,
        kind: Kind,
        request: R,
        feed: &mpsc::UnboundedSender<Input>,
        decide: impl FnOnce(R::Response) -> Option<Action> + Send + 'static,
    ) {
        let ticket = Uuid::new_v4();
        let prepared = self.cx.prepare_request(request);
        let handle = prepared.cancellation_handle();
        let feed = feed.clone();
        let sent = prepared.on_receiving_result(async move |result| {
            let action = result
                .inspect_err(|error| tracing::warn!(%error, "the editor's answer failed"))
                .ok()
                .and_then(decide);
            let _ = feed.send(Input::Answered {
                session,
                item,
                ticket,
                action,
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
    /// whoever shows it: declining it would take the answer from them. Decided when the questions
    /// are first seen, and again after a lost connection, which may have taken the answer with it.
    fn leave_or_decline(&mut self, item: ItemId, request: ValidatedQuestionRequest) {
        if self.follow.running_ours() {
            let session_id = self.session();
            self.decide(
                session_id,
                question_response(session_id, item, QuestionReply::Declined {}),
            );
        }
        self.requests.dealt_with(item, request);
    }

    /// The editor answered request `ticket` about `item` with `action`, `None` when it decided
    /// nothing. It is sent if the request is still open and the item still waits as it was asked.
    /// A failed answer, a cancelled permission request, an option that was not offered and an
    /// action this version does not know decide nothing, so that a Client that may still answer is
    /// not cut off. A request we withdrew comes back cancelled and finds itself gone, so it is
    /// ignored.
    pub(super) fn answered(
        &mut self,
        session: Uuid,
        item: ItemId,
        ticket: Uuid,
        action: Option<Action>,
    ) {
        // A stopped thread withdrew every request, and the Daemon the answer was for is gone: what
        // arrives after the notice answers nothing (`Requests::answered`).
        if !self
            .requests
            .answered(&self.follow.replicas().waiting(), item, ticket)
        {
            tracing::info!(%item, "ignoring an answer to a request that is gone");
            return;
        }
        match action {
            Some(action) => self.decide(session, action),
            None => tracing::info!(%item, "the editor decided nothing"),
        }
    }

    /// Sends the decision or answer `action` to Session `session`. The reply is not read: a
    /// refusal because another Client decided first or the call moved on changes nothing here.
    fn decide(&mut self, session: Uuid, action: Action) {
        if !self.send_to(session, RequestId::new_v4(), action) {
            tracing::warn!(session = %self.id, "could not send the decision");
        }
    }
}

fn question_response(session_id: Uuid, item: ItemId, reply: QuestionReply) -> Action {
    Action::QuestionResponse(QuestionResponse {
        id: QuestionId {
            session_id,
            tool_item_id: item,
        },
        reply,
    })
}
