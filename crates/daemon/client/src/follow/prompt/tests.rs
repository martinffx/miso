use super::*;
use chrono::Utc;
use miso_core::types::event::{DraftDelta, Rejection, SessionDraft};
use miso_core::types::{
    DelegatedResultTurn, ResultAttribution, RunOutcome, UserMessage, apply_response_text,
    apply_start_assistant_turn,
};
use uuid::Uuid;

/// A thread's Session as the Daemon writes it, and the prompts that follow it. Each `commit`
/// does what the owner does: the lines first, then the fold.
pub(super) struct Scene {
    pub(super) session: Session,
    pub(super) prompts: PromptCalls,
}

impl Scene {
    pub(super) fn new() -> Self {
        Self {
            session: Session::default(),
            prompts: PromptCalls::default(),
        }
    }

    pub(super) fn begin(&mut self) -> RequestId {
        self.begin_with("")
    }

    /// A prompt that submitted `text`.
    pub(super) fn begin_with(&mut self, text: &str) -> RequestId {
        let id = Uuid::new_v4();
        self.prompts.begin(id, text, &self.session);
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

// ---- Delegated Results

/// A Delegated Result of `outcome` in `delivery`, after what the Session holds.
pub(super) fn push_result(scene: &mut Scene, outcome: RunOutcome, delivery: ResultDeliveryState) {
    let result = ResultAttribution {
        assignment_number: 0,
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

/// The loop takes up the results being delivered: they go Accepted in a line, and the Assistant
/// Turn that answers them starts after it.
pub(super) fn accept_results(scene: &mut Scene) {
    scene.commit(None, |draft| {
        draft.apply_certain_decider(Session::accept_child_results);
    });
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
        // An Accepted result is answered by the Assistant Turn after it.
        if delivery == ResultDeliveryState::Accepted {
            push_result(&mut scene, outcome.clone(), ResultDeliveryState::Submitting);
            accept_results(&mut scene);
            apply_start_assistant_turn(&mut scene.session).unwrap();
            scene.finish_reply();
        } else {
            push_result(&mut scene, outcome.clone(), delivery);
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
fn a_held_root_does_not_wait_for_a_waiting_result() {
    for held in [true, false] {
        let mut scene = Scene::new();
        let id = scene.begin();
        scene.run(id, "go");
        if held {
            scene.commit(None, |draft| {
                draft.apply_certain_decider(Session::record_stop);
            });
        }
        push_result(&mut scene, completed(), ResultDeliveryState::Pending);

        let answers = scene.settle();

        assert_eq!(answers, if held { finished(id) } else { Vec::new() });
    }
}

#[test]
fn an_accepted_result_is_held_until_its_assistant_turn_has_started() {
    let mut scene = Scene::new();
    let id = scene.begin();
    scene.run(id, "go");
    push_result(&mut scene, completed(), ResultDeliveryState::Submitting);
    accept_results(&mut scene);

    assert!(scene.settle().is_empty());
    apply_start_assistant_turn(&mut scene.session).unwrap();
    scene.finish_reply();
    assert_eq!(scene.settle(), finished(id));
}

// ---- whose items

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
fn an_error_from_before_is_not_its_and_the_same_words_in_a_new_error_are() {
    let mut scene = Scene::new();
    scene
        .session
        .live_mut()
        .set_error(AgentError::Other("old trouble".into()));
    let id = scene.begin();
    scene.run(id, "go");
    assert_eq!(scene.settle(), finished(id), "the old error is not its");

    let mut scene = Scene::new();
    let id = scene.begin();
    let turn = scene.type_in(Some(id), "go");
    scene.take_up(turn);
    scene.start_reply();
    scene.commit(None, |draft| {
        draft.apply_certain_decider(|s| {
            s.interrupt_assistant_turn(miso_core::types::InterruptCause::ProviderFailure)
        });
    });
    let error = AgentError::Other("old trouble".into());
    scene.session.live_mut().set_error(error.clone());
    scene.prompts.errored(&error, &scene.session);

    assert_eq!(
        scene.settle(),
        failed(id, "old trouble"),
        "the same words in a new error are a new error"
    );
}

#[test]
fn a_snapshot_matches_the_prompts_whose_lines_were_missed_to_new_items_by_text() {
    let mut scene = Scene::new();
    let first = scene.begin_with("fix it");
    let second = scene.begin_with("fix it");
    // The Daemon ran one turn while the thread could not follow; no line of it was seen.
    let mut daemon = Scene::new();
    daemon.run(Uuid::new_v4(), "fix it");

    scene
        .prompts
        .snapshotted(&scene.session, &daemon.session, 9, RootLoop::Same);
    scene.session = daemon.session.clone();

    assert_eq!(scene.prompts.ours().len(), 1, "the one new item is ours");
    assert_eq!(scene.settle(), finished(first), "it took the first prompt");
    assert!(
        scene.prompts.is_open(),
        "{second} has no item of its own yet"
    );
}
