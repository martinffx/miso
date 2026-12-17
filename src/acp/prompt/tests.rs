use super::*;
use crate::agent::types::event::{DraftDelta, Rejection, SessionDraft};
use crate::agent::types::{
    DelegatedResultTurn, LiveChange, ResultAttribution, RunOutcome, UserMessage, apply_decider,
    apply_response_text, apply_start_assistant_turn,
};
use chrono::Utc;
use uuid::Uuid;

/// A thread's Session as the Daemon writes it, and the prompts that follow it. Each `commit`
/// does what the owner does: the lines first, then the fold.
pub(super) struct Scene {
    pub(super) session: Session,
    pub(super) prompts: Prompts,
}

impl Scene {
    pub(super) fn new() -> Self {
        Self {
            session: Session::default(),
            prompts: Prompts::default(),
        }
    }

    pub(super) fn begin(&mut self) -> RequestId {
        let id = Uuid::new_v4();
        self.prompts.begin(id, &self.session);
        id
    }

    /// One commit of `steps`, as lines carrying `request`, in one piece.
    pub(super) fn commit(
        &mut self,
        request: Option<RequestId>,
        steps: impl FnOnce(&mut SessionDraft),
    ) {
        let mut draft = SessionDraft::new(self.session.clone());
        steps(&mut draft);
        let (after, events, _deltas): (_, _, Vec<DraftDelta>) = draft.into_parts();
        let last = events.len().saturating_sub(1);
        let lines: Vec<LogLine> = events
            .into_iter()
            .enumerate()
            .map(|(index, event)| LogLine {
                seq: index as u64 + 1,
                at: Utc::now(),
                request_id: request,
                event,
                end: index == last,
            })
            .collect();
        self.prompts.committed(&lines, &self.session, &after);
        self.session = after;
    }

    /// A User Turn typed by `request`, still Pending.
    pub(super) fn type_in(&mut self, request: Option<RequestId>, text: &str) -> TurnId {
        let mut turn = None;
        self.commit(request, |draft| {
            turn = draft
                .apply_decider(|s| s.create_pending_user_turn(UserMessage::new(text)))
                .ok();
        });
        turn.unwrap()
    }

    /// The loop takes every queued turn up: Ready, Submitting, then Done with the first event.
    pub(super) fn take_up(&mut self, turn: TurnId) {
        self.commit(None, |draft| {
            draft
                .apply_decider(|s| s.mark_user_turn_ready(turn))
                .unwrap();
            draft.apply_certain_decider(|s| s.select_ready_user_turns());
        });
        self.commit(None, |draft| {
            draft
                .apply_decider(|s| s.mark_submitting_user_turns_done(&[turn]))
                .unwrap();
        });
    }

    /// The Assistant Turn starts, which is a delta and no line.
    pub(super) fn start_reply(&mut self) {
        apply_start_assistant_turn(&mut self.session).unwrap();
        apply_response_text(&mut self.session, "working").unwrap();
    }

    pub(super) fn finish_reply(&mut self) {
        self.commit(None, |draft| {
            draft
                .apply_decider(Session::finalize_assistant_turn)
                .unwrap();
        });
    }

    pub(super) fn settle(&mut self) -> Vec<(RequestId, Answer)> {
        self.prompts.settle(&self.session, || false)
    }

    pub(super) fn settle_with_subagents(&mut self) -> Vec<(RequestId, Answer)> {
        self.prompts.settle(&self.session, || true)
    }

    /// Runs one prompt's turn from its lines to the end of the reply.
    pub(super) fn run(&mut self, request: RequestId, text: &str) {
        let turn = self.type_in(Some(request), text);
        self.take_up(turn);
        self.start_reply();
        self.finish_reply();
    }
}

pub(super) fn finished(id: RequestId) -> Vec<(RequestId, Answer)> {
    vec![(id, Answer::Finished)]
}

pub(super) fn failed(id: RequestId, message: &str) -> Vec<(RequestId, Answer)> {
    vec![(id, Answer::Failed(message.into()))]
}

pub(super) fn accepted() -> Reply {
    Reply::Accepted {
        seqs: 1..=1,
        outcome: Some(Outcome::UserTurn),
    }
}

// ---- when it ends

#[test]
fn a_prompt_ends_once_its_item_is_taken_up_and_everything_has_settled() {
    let mut scene = Scene::new();
    let id = scene.begin();
    assert!(scene.settle().is_empty(), "nothing of it has been seen");

    let turn = scene.type_in(Some(id), "fix the build");
    assert!(scene.settle().is_empty(), "queued");
    scene.commit(None, |draft| {
        draft
            .apply_decider(|s| s.mark_user_turn_ready(turn))
            .unwrap();
    });
    assert!(scene.settle().is_empty(), "ready");
    scene.commit(None, |draft| {
        draft.apply_certain_decider(|s| s.select_ready_user_turns());
    });
    assert!(scene.settle().is_empty(), "submitting");
    scene.commit(None, |draft| {
        draft
            .apply_decider(|s| s.mark_submitting_user_turns_done(&[turn]))
            .unwrap();
    });
    assert!(
        scene.settle().is_empty(),
        "done, and the Assistant Turn is a delta that follows the line"
    );
    scene.start_reply();
    assert!(scene.settle().is_empty(), "streaming");
    scene.finish_reply();

    assert_eq!(scene.settle(), finished(id));
    assert!(scene.settle().is_empty(), "answered once");
}

#[test]
fn a_commit_that_is_only_partly_in_holds_it() {
    let mut scene = Scene::new();
    let id = scene.begin();
    scene.run(id, "go");
    let line = |end| LogLine {
        seq: 99,
        at: Utc::now(),
        request_id: None,
        event: SessionEvent::Rejected {
            reason: Rejection::TurnMoved,
        },
        end,
    };

    let session = scene.session.clone();
    scene.prompts.committed(&[line(false)], &session, &session);
    assert!(scene.settle().is_empty(), "the rest of the commit follows");

    scene.prompts.committed(&[line(true)], &session, &session);
    assert_eq!(scene.settle(), finished(id));
}

#[test]
fn a_call_parked_on_an_approval_keeps_it_open() {
    let mut scene = Scene::new();
    let id = scene.begin();
    let turn = scene.type_in(Some(id), "run it");
    scene.take_up(turn);
    apply_start_assistant_turn(&mut scene.session).unwrap();
    let tool = apply_decider(&mut scene.session, |s| {
        s.append_provider_tool_call("fc_1", "call_1", "shell", r#"{"command":"pwd"}"#)
    })
    .unwrap();
    let gate = crate::tool::GateRequest {
        arguments: serde_json::json!({"command": "pwd"}),
        approval: Some(crate::tool::ApprovalRequest {
            shell: None,
            title: "Run shell command".into(),
            details: serde_json::json!({}),
        }),
        exclusive_resource: None,
    };
    apply_decider(&mut scene.session, |s| s.prepare_provider_tool(tool, gate)).unwrap();
    scene.commit(None, |draft| {
        draft.apply_certain_decider(Session::await_tool_response);
    });

    assert!(
        !scene.session.is_executing(),
        "the Session itself calls this idle, which is why it is not the test"
    );
    assert!(scene.settle().is_empty());
}

#[test]
fn a_recorded_user_turn_does_not_hold_it() {
    let mut scene = Scene::new();
    let id = scene.begin();
    scene.run(id, "go");
    scene
        .session
        .turns_mut_for_test()
        .push(Turn::User(UserTurn::for_test(
            Uuid::new_v4(),
            Utc::now(),
            &["!ls"],
            UserTurnStatus::Recorded,
        )));

    assert_eq!(scene.settle(), finished(id));
}

#[test]
fn an_unfinished_subagent_holds_it_until_the_root_ends_it() {
    let mut scene = Scene::new();
    let id = scene.begin();
    scene.run(id, "go");

    assert!(scene.settle_with_subagents().is_empty());
    assert_eq!(scene.settle(), finished(id));
}

// ---- Delegated Results

/// A Delegated Result of `outcome` in `delivery`, after what the Session holds.
pub(super) fn push_result(scene: &mut Scene, outcome: RunOutcome, delivery: ResultDeliveryState) {
    let result = ResultAttribution {
        child_session_id: Uuid::new_v4(),
        definition: "general".into(),
        color: None,
        label: "check".into(),
        outcome,
        delivery,
    };
    scene
        .session
        .turns_mut_for_test()
        .push(Turn::DelegatedResult(DelegatedResultTurn::for_test(
            Uuid::new_v4(),
            Utc::now(),
            result,
        )));
}

pub(super) fn completed() -> RunOutcome {
    RunOutcome::Completed {
        response: "done".into(),
    }
}

#[test]
fn a_delegated_result_waiting_to_be_answered_holds_it() {
    let cancelled = || RunOutcome::Cancelled {
        incomplete_response: String::new(),
    };
    for (outcome, delivery, holds) in [
        (completed(), ResultDeliveryState::Pending, true),
        (
            RunOutcome::Failed {
                error: "boom".into(),
                incomplete_response: String::new(),
            },
            ResultDeliveryState::Pending,
            true,
        ),
        (completed(), ResultDeliveryState::Submitting, true),
        // Cancelled work is delivered with the next prompt, not unasked.
        (cancelled(), ResultDeliveryState::Pending, false),
        (completed(), ResultDeliveryState::Accepted, false),
    ] {
        let mut scene = Scene::new();
        let id = scene.begin();
        scene.run(id, "go");
        push_result(&mut scene, outcome.clone(), delivery);
        // An Accepted result is answered by the Assistant Turn after it.
        if delivery == ResultDeliveryState::Accepted {
            apply_start_assistant_turn(&mut scene.session).unwrap();
            scene.finish_reply();
        }

        let answers = scene.settle();

        assert_eq!(
            answers.is_empty(),
            holds,
            "{outcome:?} {delivery:?}: {answers:?}"
        );
    }
}

#[test]
fn an_accepted_result_is_held_until_its_assistant_turn_has_started() {
    let mut scene = Scene::new();
    let id = scene.begin();
    scene.run(id, "go");
    push_result(&mut scene, completed(), ResultDeliveryState::Accepted);

    assert!(scene.settle().is_empty());
    apply_start_assistant_turn(&mut scene.session).unwrap();
    scene.finish_reply();
    assert_eq!(scene.settle(), finished(id));
}

// ---- whose items

#[test]
fn an_item_is_ours_whether_its_line_comes_before_the_reply_or_after() {
    for reply_first in [false, true] {
        let mut scene = Scene::new();
        let id = scene.begin();
        let mut keys = Vec::new();
        if reply_first {
            scene.prompts.replied(id, &accepted());
        }
        let turn = scene.type_in(Some(id), "mine");
        keys.push(UserKey { turn, index: 0 });
        if !reply_first {
            scene.prompts.replied(id, &accepted());
        }
        scene.take_up(turn);
        let other = scene.type_in(None, "someone else's");

        assert!(scene.prompts.ours().contains(&keys[0]), "{reply_first}");
        assert!(
            !scene.prompts.ours().contains(&UserKey {
                turn: other,
                index: 0
            }),
            "a line without our request id is not ours"
        );
    }
}

#[test]
fn only_the_items_a_request_added_are_ours() {
    let mut scene = Scene::new();
    let first = scene.begin();
    let second = scene.begin();
    let turn = scene.type_in(Some(first), "one");
    scene.commit(Some(second), |draft| {
        draft
            .apply_decider(|s| s.append_to_user_turn(turn, UserMessage::new("two")))
            .unwrap();
    });

    assert!(scene.prompts.ours().contains(&UserKey { turn, index: 0 }));
    assert!(scene.prompts.ours().contains(&UserKey { turn, index: 1 }));
    scene.take_up(turn);
    scene.start_reply();
    scene.finish_reply();
    assert_eq!(
        scene.settle(),
        vec![(first, Answer::Finished), (second, Answer::Finished)],
        "both prompts are answered, in the order they were sent"
    );
}

#[test]
fn lines_of_a_prompt_that_has_already_ended_are_still_ours() {
    let mut scene = Scene::new();
    let id = scene.begin();
    scene.prompts.refused(id, "no".into());
    assert_eq!(scene.settle(), failed(id, "no"));

    let turn = scene.type_in(Some(id), "late");

    assert!(scene.prompts.ours().contains(&UserKey { turn, index: 0 }));
}

// ---- how it fails

#[test]
fn a_rejected_or_failed_reply_or_a_refusal_fails_it_with_its_message() {
    let mut scene = Scene::new();
    let rejected = scene.begin();
    let unsaved = scene.begin();
    let refused = scene.begin();
    scene.prompts.replied(
        rejected,
        &Reply::Rejected {
            reason: Rejection::Blank,
        },
    );
    scene.prompts.replied(
        unsaved,
        &Reply::Failed {
            message: "disk full".into(),
        },
    );
    scene
        .prompts
        .refused(refused, "the Session is not live".into());

    assert_eq!(
        scene.settle(),
        vec![
            (rejected, Answer::Failed("Message is empty".into())),
            (unsaved, Answer::Failed("disk full".into())),
            (refused, Answer::Failed("the Session is not live".into())),
        ]
    );
}

#[test]
fn a_reply_with_no_outcome_ends_it_because_a_client_only_built_in_runs_nothing() {
    let mut scene = Scene::new();
    let id = scene.begin();

    scene.prompts.replied(
        id,
        &Reply::Accepted {
            seqs: 1..=1,
            outcome: None,
        },
    );

    assert_eq!(scene.settle(), finished(id));
}

#[test]
fn a_reply_that_ran_no_turn_ends_it() {
    let mut scene = Scene::new();
    let id = scene.begin();

    scene.prompts.replied(
        id,
        &Reply::Accepted {
            seqs: 1..=1,
            outcome: Some(Outcome::Exit),
        },
    );

    assert_eq!(scene.settle(), finished(id));
}

#[test]
fn a_new_live_error_fails_it_and_one_from_before_does_not() {
    let mut scene = Scene::new();
    scene
        .session
        .live_mut()
        .set_error(AgentError::Other("old trouble".into()));
    let id = scene.begin();
    scene.run(id, "go");
    assert_eq!(scene.settle(), finished(id), "the old error is not its");

    let mut scene = Scene::new();
    scene
        .session
        .live_mut()
        .set_error(AgentError::Other("old trouble".into()));
    let id = scene.begin();
    let turn = scene.type_in(Some(id), "go");
    scene.take_up(turn);
    scene
        .session
        .live_mut()
        .set_error(AgentError::Other("old trouble".into()));

    assert_eq!(
        scene.settle(),
        failed(id, "old trouble"),
        "the same words in a new error are a new error"
    );
}

#[test]
fn a_turn_that_was_taken_back_fails_it_naming_what_could_not_load() {
    let mut scene = Scene::new();
    let id = scene.begin();
    let turn = scene.type_in(Some(id), "read @missing.txt");
    scene.commit(None, |draft| {
        draft.apply_decider(|s| s.reject_user_turn(turn)).unwrap();
    });
    let failure = crate::agent::protocol::PreparationFailure {
        token: "@missing.txt".into(),
        reason: crate::agent::protocol::PreparationFailureReason::MissingFile,
    };
    scene.session = scene.session.apply_live(&LiveChange::PreparationFailed {
        submission_id: Uuid::new_v4(),
        failures: vec![failure],
    });

    assert_eq!(
        scene.settle(),
        failed(id, "could not load @missing.txt: file not found")
    );
}

#[test]
fn a_failed_thread_fails_every_prompt_with_its_reason() {
    let mut scene = Scene::new();
    let first = scene.begin();
    let second = scene.begin();

    assert_eq!(
        scene.prompts.fail_all("lost the connection"),
        vec![
            (first, Answer::Failed("lost the connection".into())),
            (second, Answer::Failed("lost the connection".into())),
        ]
    );
    assert!(scene.settle().is_empty());
}
