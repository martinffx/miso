//! A User Turn or Delegated Result that falls back from Submitting to the queue: the loop gave up
//! starting, so the prompts it leaves are answered and never held. Their own turn must have been
//! Ready for it, or taken up and waiting for a result.

use agent_client_protocol::v1::schema::StopReason;
use uuid::Uuid;

use super::open::Open;
use super::prompt::subagent;
use super::stop::failed_with;
use miso_core::protocol::{Reply, RequestId};
use miso_core::tool::ToolResult;
use miso_core::types::{
    ApprovedPlan, LiveChange, RunOutcome, Session, TurnId, UserMessage, UserTurnStatus,
    apply_decider,
};

impl Open {
    pub(super) fn latest_turn(&self) -> TurnId {
        self.script.session().turns().last().unwrap().id()
    }

    /// The Daemon accepts Cancel `cancel`.
    pub(super) fn accept_cancel(&mut self, cancel: RequestId) {
        self.conn.reply(
            cancel,
            Reply::Accepted {
                seqs: 1..=1,
                outcome: None,
            },
        );
    }

    /// The Daemon puts the Submitting turns back in the queue, as a failure or a Cancel does.
    pub(super) fn revert(&mut self, request: Option<RequestId>) {
        let updates = self.script.commit(request, |draft| {
            let submitting = draft.session().submitting_user_turn_ids();
            draft
                .apply_decider(|s| s.revert_submitting_user_turns_to_ready(&submitting))
                .unwrap();
        });
        self.conn.feed(updates);
    }

    /// The Daemon makes the latest turn Ready, which waits behind whatever is starting.
    fn ready(&mut self) {
        let turn = self.latest_turn();
        let updates = self.script.commit(None, |draft| {
            draft
                .apply_decider(|s| s.mark_user_turn_ready(turn))
                .unwrap();
        });
        self.conn.feed(updates);
    }

    /// Another Client's turn launched a Subagent, which finished: its result is being delivered.
    fn result_submitting(&mut self) {
        self.type_in(None, "look around");
        self.take_up();
        self.say("launched");
        self.deliver_a_child_result();
    }

    /// The open reply launched a Subagent: the reply ends, the Subagent finishes and its result
    /// is being delivered.
    pub(super) fn deliver_a_child_result(&mut self) {
        let child = subagent(self.script.session());
        self.conn.update(miso_client::Update::Live {
            after_seq: 0,
            change: LiveChange::ChildStarted {
                session_id: child.id(),
                delegation: child.delegation().unwrap().clone(),
            },
        });
        self.finish();
        let mut settled = child.clone();
        apply_decider(&mut settled, |s| {
            s.settle_delegation(RunOutcome::Completed {
                response: "all quiet".into(),
            })
        })
        .unwrap();
        let ended = self.script.commit(None, |draft| {
            draft.apply_certain_decider(|s| s.import_child_result(&settled));
            draft.emit(LiveChange::ChildEnded {
                session_id: settled.id(),
                context_breakdown: None,
                outcome: settled.delegation().unwrap().outcome().unwrap().clone(),
            });
            draft.apply_certain_decider(|s| s.select_child_results());
        });
        self.conn.feed(ended);
    }
}

/// A result that is being delivered goes back to Pending in a commit of `request` that interrupts
/// nothing, with our prompt Ready behind it: how our prompt is answered.
async fn result_back(
    request: Option<RequestId>,
) -> Result<StopReason, agent_client_protocol::Error> {
    let mut open = Open::new().await;
    open.result_submitting();
    let (prompted, ours) = open.prompt("next");
    open.accept(ours);
    open.type_in(Some(ours), "next");
    open.ready();

    let updates = open.script.commit(request, |draft| {
        draft.apply_certain_decider(Session::revert_child_results);
    });
    open.conn.feed(updates);

    prompted.answer().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_result_back_to_pending_after_a_cancel_ends_the_prompt_behind_it_as_cancelled() {
    let answer = result_back(Some(Uuid::new_v4())).await;

    assert_eq!(answer.unwrap(), StopReason::Cancelled);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_result_back_to_pending_with_no_cancel_fails_the_prompt_behind_it() {
    failed_with(result_back(None).await, "failed before it started");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_ahead_that_goes_back_leaves_a_prompt_still_loading_open() {
    for materializing in [false, true] {
        let mut open = Open::new().await;
        open.type_in(None, "theirs");
        open.submit();
        let (mut prompted, ours) = open.prompt("mine");
        open.accept(ours);
        open.type_in(Some(ours), "mine");
        if materializing {
            let turn = open.latest_turn();
            let updates = open.script.commit(None, |draft| {
                draft
                    .apply_decider(|s| s.start_user_turn_materialization(turn))
                    .unwrap();
            });
            open.conn.feed(updates);
        }

        open.revert(None);
        assert!(
            prompted.still_open().await,
            "materializing: {materializing}"
        );

        // Its text is loaded: the loop takes both turns up.
        if materializing {
            open.ready();
        }
        open.take_up();
        open.say("both");
        open.finish();
        assert_eq!(prompted.answer().await.unwrap(), StopReason::EndTurn);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tuis_turn_that_goes_back_ends_the_prompt_ready_behind_it() {
    let mut open = Open::new().await;
    open.type_in(Some(Uuid::new_v4()), "from the tui");
    open.submit();
    let (prompted, ours) = open.prompt("mine");
    open.accept(ours);
    open.type_in(Some(ours), "mine");
    open.ready();

    open.revert(None);

    failed_with(prompted.answer().await, "failed before it started");
}

/// An Approved Plan's turn or a `!` command's goes back to Recorded, not to Ready: the loop gave up
/// all the same.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_ahead_that_goes_back_to_recorded_ends_the_prompt_ready_behind_it() {
    for shell in [false, true] {
        let mut open = Open::new().await;
        let ahead = open.script.commit(None, |draft| {
            if shell {
                let (turn, _) = draft.apply_certain_decider(|s| s.begin_user_shell_call("ls"));
                let ran = ToolResult::Interrupted { output: None };
                draft
                    .apply_decider(|s| s.settle_user_shell_call(turn, ran))
                    .unwrap();
            } else {
                let plan = ApprovedPlan {
                    path: "/plans/draft.md".into(),
                    markdown: "# Plan".into(),
                    note: None,
                };
                let message = UserMessage {
                    plan: Some(plan),
                    ..UserMessage::new("build it")
                };
                draft
                    .apply_decider(|s| s.create_pending_user_turn(message))
                    .unwrap();
            }
        });
        open.conn.feed(ahead);
        let turn = open.latest_turn();
        open.submit();
        let (prompted, ours) = open.prompt("mine");
        open.accept(ours);
        open.type_in(Some(ours), "mine");
        open.ready();

        open.revert(None);
        let status = open.script.session().user_turn(turn).unwrap().status();
        assert_eq!(status, UserTurnStatus::Recorded, "shell: {shell}");

        failed_with(prompted.answer().await, "failed before it started");
    }
}
