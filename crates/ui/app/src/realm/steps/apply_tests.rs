//! The steps driven through real stores and a real Live Session: what a publish does to the
//! stores and the Commands it sends. Asserted through selectors, never private fields.

use super::*;
use miso_core::protocol::{
    Action, AgentError, Decision, Outcome, QuestionId, QuestionResponse, Reply,
};
use miso_core::question::QuestionReply;
use miso_core::types::Session;
use miso_core::types::event::Rejection;
use miso_core::types::{AssistantTurn, Item, ToolItem, Turn, TurnStatus};
use miso_core::types::{apply_decider, apply_model};
use miso_ui_store::agent::SubmissionSource;
use miso_ui_store::agent::{ReplyOutcome, awaiting, is_awaiting, pending_model, question_failure};
use miso_ui_store::test_support::{LiveFixture, accepted, child_with_outcome};
use miso_ui_store::turn::{HeldTurn, TurnAction, TurnSummary};
use miso_ui_store::ui::{PickerRequest, UiAction, config_open, pending, picker_open, quit};
use miso_ui_views::send_submission;

mod handover;
mod plan_retry;

pub(super) struct Rig {
    pub(super) fixture: LiveFixture,
    pub(super) agent: Shared<AgentStore>,
    pub(super) ui: Shared<UiStore>,
    composer: Shared<ComposerStore>,
    observed: Option<Seen>,
    sent: miso_ui_store::test_support::ActionReceiver,
}

impl Rig {
    pub(super) fn new() -> Self {
        let fixture = LiveFixture::new();
        let sent = fixture.receiver();
        let agent = Shared::new(fixture.store());
        Self {
            fixture,
            agent,
            ui: Shared::default(),
            composer: Shared::new(ComposerStore::new(Arc::default())),
            observed: None,
            sent,
        }
    }

    /// The Agent changes its Session, the UI pins it and runs the steps once; returns whether
    /// the keyboard is to be given again.
    pub(super) fn publish(&mut self, change: impl FnOnce(&mut Session)) -> bool {
        self.fixture.edit(change);
        self.observe()
    }

    /// The root lists a new version of a Subagent.
    pub(super) fn publish_child(&mut self, child: Session) -> bool {
        self.fixture.put_child(child);
        self.observe()
    }

    /// The Agent starts another Session.
    fn publish_new_session(&mut self) -> bool {
        let fresh = Session::default();
        self.fixture.seat_on(&fresh);
        self.observe()
    }

    /// What a frame does with the Session: the steps, then the shown-prompt step that follows
    /// them when the keys are derived.
    pub(super) fn observe(&mut self) -> bool {
        miso_ui_store::test_support::drain_load(&mut self.agent.borrow_mut());
        let refocus = observe(&mut self.observed, &self.agent, &self.ui, &self.composer).refocus;
        shown_prompt(&self.agent, &self.ui);
        refocus
    }

    /// Types `text` and submits it as the Composer does; returns the submission id.
    fn submit(&mut self, text: &str) -> uuid::Uuid {
        self.composer.borrow_mut().edit(text, text.len());
        let source = SubmissionSource::Composer {
            draft: text.into(),
            kind: miso_ui_store::composer::DraftKind::Prompt,
            agent: None,
        };
        let id = self.agent.borrow_mut().submit(text.into(), source).unwrap();
        self.sent.try_recv().unwrap();
        id
    }

    /// The connection to the Agent drops and cannot be made again.
    fn disconnect(&self) {
        miso_ui_store::test_support::disconnect(&self.fixture.wire, &mut self.agent.borrow_mut());
    }

    fn draft(&self) -> String {
        self.composer.borrow().draft().to_string()
    }

    fn notice(&self) -> Option<String> {
        match self.ui.borrow().select(|state| state.turn.notice()) {
            Some(TurnSummary::Error(message) | TurnSummary::Notice(message)) => Some(message),
            _ => None,
        }
    }

    pub(super) fn dispatch(&self, action: UiAction) {
        self.ui.borrow_mut().dispatch(action);
    }

    /// The Agent answers a request the UI sends with `action`; no frame has drained it yet.
    fn settle_reply_to(&mut self, send: impl FnOnce(&mut AgentStore) -> bool) {
        assert!(send(&mut self.agent.borrow_mut()));
        self.sent.try_recv().unwrap();
        let id = self.sent.last_request_id().unwrap();
        self.sent.reply_to(id, accepted_without_outcome());
    }

    /// The Agent answers the request sent last with `reply`.
    fn answer(&mut self, reply: Reply) {
        let id = self.sent.last_request_id().unwrap();
        self.sent.reply_to(id, reply);
    }

    /// The Agent answers the submission sent last with `outcome`, and a frame follows.
    fn accept(&mut self, outcome: Outcome) -> bool {
        self.answer(accepted(outcome));
        self.observe()
    }

    fn hold(&self) -> Option<HeldTurn> {
        self.ui.borrow().select(|state| state.turn.hold)
    }

    fn sent(&mut self) -> Vec<Action> {
        std::iter::from_fn(|| self.sent.try_recv().ok()).collect()
    }
}

fn accepted_without_outcome() -> Reply {
    Reply::Accepted {
        seqs: std::ops::RangeInclusive::new(1, 0),
        outcome: None,
    }
}

fn asking(session: &mut Session) {
    let input = serde_json::json!({"questions":[{"id":"a","question":"Pick","options":[{"label":"Rust"}]}]}).to_string();
    let item = Item::Tool(ToolItem::fixture_asked(input).with_id(uuid::Uuid::new_v4()));
    session
        .turns_mut_for_test()
        .push(Turn::Assistant(AssistantTurn::for_test(
            TurnStatus::AwaitingToolResponse,
            chrono::Utc::now(),
            vec![item],
        )));
}

#[test]
fn an_unchanged_session_runs_no_step() {
    let mut rig = Rig::new();
    rig.publish(|_| {});
    rig.dispatch(UiAction::Turn(TurnAction::Notice(Some(
        TurnSummary::Error("kept".into()),
    ))));
    rig.composer.borrow_mut().edit("typing", 6);

    let refocus = rig.observe();

    assert!(!refocus);
    assert_eq!(rig.notice().as_deref(), Some("kept"));
    assert_eq!(rig.draft(), "typing");
    assert_eq!(rig.sent(), vec![]);
}

#[test]
fn a_new_session_forgets_what_the_last_one_showed_and_asks_for_the_keyboard() {
    let mut rig = Rig::new();
    assert!(!rig.publish(|_| {}), "a first Session replaces nothing");
    rig.dispatch(UiAction::Turn(TurnAction::Notice(Some(
        TurnSummary::Error("old".into()),
    ))));
    rig.dispatch(UiAction::Turn(TurnAction::Hold(Some(HeldTurn::NextAfter(
        None,
    )))));

    assert!(rig.publish_new_session());

    assert_eq!(rig.notice(), None);
    assert_eq!(rig.ui.borrow().select(|state| state.turn.hold), None);
}

#[test]
fn an_accepted_turn_clears_the_unchanged_draft_once_and_records_history() {
    let mut rig = Rig::new();
    rig.publish(|_| {});
    rig.submit("hello");

    let refocus = rig.accept(Outcome::UserTurn);

    assert!(refocus);
    assert_eq!(rig.draft(), "");
    assert!(rig.composer.borrow_mut().older(), "the draft is in history");
    assert!(awaiting(rig.agent.borrow().state()).is_none());
}

#[test]
fn an_edited_draft_survives_the_acceptance_of_what_was_sent() {
    let mut rig = Rig::new();
    rig.publish(|_| {});
    rig.submit("hello");
    rig.composer.borrow_mut().edit("hello again", 11);

    rig.accept(Outcome::UserTurn);

    assert_eq!(rig.draft(), "hello again");
}

#[test]
fn a_rejected_submission_shows_the_failure_and_keeps_the_draft() {
    let mut rig = Rig::new();
    rig.publish(|_| {});
    rig.submit("hello");
    rig.answer(Reply::Rejected {
        reason: Rejection::Blank,
    });

    rig.observe();

    assert_eq!(rig.draft(), "hello");
    assert!(rig.notice().unwrap().contains("Message is empty"));
    assert!(
        awaiting(rig.agent.borrow().state()).is_none(),
        "a failed outcome ends the wait"
    );
}

#[test]
fn a_failed_reply_for_a_submission_no_longer_awaited_leaves_the_wait_alone() {
    let mut rig = Rig::new();
    rig.publish(|_| {});
    rig.submit("hello");
    let earlier = rig.sent.last_request_id().unwrap();
    let id = rig.submit("again");
    rig.sent.reply_to(
        earlier,
        Reply::Failed {
            message: "other".into(),
        },
    );

    rig.observe();

    assert!(is_awaiting(rig.agent.borrow().state(), id));
    assert_eq!(rig.draft(), "again");
    assert_eq!(rig.notice(), None);
}

#[test]
fn a_builtin_outcome_opens_the_providers_picker_config_or_quits() {
    for (outcome, check) in [
        (
            Outcome::Providers(vec![]),
            (|rig: &Rig| rig.ui.borrow().select(picker_open).is_some()) as fn(&Rig) -> bool,
        ),
        (Outcome::Config(vec![]), |rig| {
            rig.ui.borrow().select(config_open)
        }),
        (Outcome::Exit, |rig| rig.ui.borrow().select(quit)),
    ] {
        let mut rig = Rig::new();
        rig.publish(|_| {});
        rig.submit("/builtin");
        let refocus = rig.accept(outcome.clone());
        assert!(check(&rig), "{outcome:?}");
        assert!(refocus, "{outcome:?}");
    }
}

#[test]
fn accepting_clear_clears_the_draft_and_sends_no_command() {
    let mut rig = Rig::new();
    rig.publish(|_| {});
    rig.submit("/clear");

    rig.accept(Outcome::NewSession { session_id: None });

    assert_eq!(rig.draft(), "");
    let turn = Shared::default();
    assert_eq!(
        selected_turn(&rig.agent, &rig.ui, &turn).summary,
        TurnSummary::Idle
    );
    assert_eq!(rig.sent(), vec![], "the UI does not send NewSession itself");
}

#[test]
fn a_builtin_does_not_open_over_a_prompt_that_arrived_meanwhile() {
    let mut rig = Rig::new();
    rig.publish(|_| {});
    rig.submit("/model");

    rig.publish(asking);
    rig.accept(Outcome::Providers(vec![]));

    assert_eq!(rig.ui.borrow().select(picker_open), None);
}

#[test]
fn a_prompt_appearing_closes_the_picker_once() {
    let mut rig = Rig::new();
    rig.publish(|_| {});
    rig.dispatch(UiAction::OpenPicker(PickerRequest::Themes));

    rig.publish(asking);
    assert_eq!(rig.ui.borrow().select(picker_open), None);

    // The prompt on screen is not a new appearance: a picker asked for now stays.
    rig.dispatch(UiAction::OpenPicker(PickerRequest::Themes));
    rig.publish(|session| apply_model(session, "openai/other".parse().unwrap()));
    assert!(rig.ui.borrow().select(picker_open).is_some());
}

#[test]
fn a_prompt_appearing_clears_a_pending_key_sequence_and_an_unrelated_publish_does_not() {
    let mut rig = Rig::new();
    rig.publish(|_| {});
    rig.dispatch(UiAction::KeyPending("ctrl+x".parse().unwrap()));

    rig.publish(|session| apply_model(session, "openai/other".parse().unwrap()));
    assert!(rig.ui.borrow().select(pending).is_some());

    rig.publish(asking);
    assert_eq!(rig.ui.borrow().select(pending), None);
}

#[test]
fn a_preparation_failure_is_shown_once_per_batch() {
    let mut rig = Rig::new();
    rig.publish(|_| {});
    let failures = || {
        vec![miso_core::protocol::PreparationFailure {
            token: "@missing".into(),
            reason: miso_core::protocol::PreparationFailureReason::MissingFile,
        }]
    };

    rig.publish(|session| {
        session
            .live_mut()
            .set_preparation_failures(uuid::Uuid::new_v4(), failures())
    });
    assert_eq!(rig.notice().as_deref(), Some("@missing: file not found"));

    rig.dispatch(UiAction::Turn(TurnAction::Notice(None)));
    rig.publish(|session| apply_model(session, "openai/other".parse().unwrap()));
    assert_eq!(rig.notice(), None, "the same batch is not reported again");

    rig.publish(|session| {
        session
            .live_mut()
            .set_preparation_failures(uuid::Uuid::new_v4(), failures())
    });
    assert_eq!(rig.notice().as_deref(), Some("@missing: file not found"));
}

#[test]
fn an_identical_batch_for_a_new_submission_is_reported_again() {
    let mut rig = Rig::new();
    rig.publish(|_| {});
    let first = uuid::Uuid::new_v4();
    rig.publish(|session| {
        session
            .live_mut()
            .set_preparation_failures(first, batch("@same"))
    });
    assert_eq!(rig.notice().as_deref(), Some("@same: file not found"));
    rig.dispatch(UiAction::Turn(TurnAction::Notice(None)));

    let second = uuid::Uuid::new_v4();
    rig.publish(|session| {
        session
            .live_mut()
            .set_preparation_failures(second, batch("@same"))
    });
    assert_eq!(rig.notice().as_deref(), Some("@same: file not found"));
}

#[test]
fn a_batch_is_reported_once_per_submission() {
    let mut rig = Rig::new();
    rig.publish(|_| {});
    let submission = uuid::Uuid::new_v4();
    rig.publish(|session| {
        session
            .live_mut()
            .set_preparation_failures(submission, batch("@same"))
    });
    assert_eq!(rig.notice().as_deref(), Some("@same: file not found"));
    rig.dispatch(UiAction::Turn(TurnAction::Notice(None)));

    // The same submission's batch arriving again (a re-sent version) is not a new report.
    rig.publish(|session| {
        session
            .live_mut()
            .set_preparation_failures(submission, batch("@same"))
    });
    rig.publish(|session| apply_model(session, "openai/other".parse().unwrap()));
    assert_eq!(rig.notice(), None);
}

#[test]
fn an_agent_error_drops_the_pending_model_once_and_a_later_pick_survives_it() {
    let mut rig = Rig::new();
    rig.publish(|_| {});
    let other: miso_core::config::ModelId = "openai/other".parse().unwrap();
    let startup = Some(other.provider());
    rig.agent
        .borrow_mut()
        .set_model(other.clone(), startup.clone());
    rig.sent();
    assert!(pending_model(rig.agent.borrow().state()).is_some());

    rig.publish(|session| {
        session
            .live_mut()
            .set_error(AgentError::Other("rejected".into()))
    });
    assert!(pending_model(rig.agent.borrow().state()).is_none());

    rig.agent.borrow_mut().set_model(other, startup);
    // An update that touches only the mode, as a running Daemon sends it: the error slice keeps
    // its identity, so the error already handled is not handled again.
    rig.fixture
        .live_change(miso_core::types::LiveChange::Mode("plan".into()));
    rig.observe();
    assert!(
        pending_model(rig.agent.borrow().state()).is_some(),
        "the handled error does not clear a newer pick"
    );
}

#[test]
fn a_repeated_identical_agent_error_drops_the_pending_model_again() {
    use miso_core::types::LiveChange;
    let mut rig = Rig::new();
    rig.publish(|_| {});
    let other: miso_core::config::ModelId = "openai/other".parse().unwrap();
    let startup = Some(other.provider());
    let refuse = |session: &mut Session| {
        *session = session.apply_live(&LiveChange::Error(Some(AgentError::Other(
            "finish the turn first".into(),
        ))));
    };

    for _ in 0..2 {
        rig.agent
            .borrow_mut()
            .set_model(other.clone(), startup.clone());
        rig.sent();
        assert!(pending_model(rig.agent.borrow().state()).is_some());
        rig.publish(refuse);
        assert!(pending_model(rig.agent.borrow().state()).is_none());
    }
}

#[test]
fn the_interrupted_hold_is_released_once_the_cancelled_turn_settles() {
    let mut rig = Rig::new();
    rig.publish(|session| {
        session
            .turns_mut_for_test()
            .push(turn_of(TurnStatus::Streaming))
    });
    rig.dispatch(UiAction::Turn(TurnAction::Hold(Some(HeldTurn::NextAfter(
        None,
    )))));

    // The Agent drains the cancelled stream: the turn inputs move, the turn is still open.
    rig.publish(|session| {
        session.turns_mut_for_test().clear();
        session
            .turns_mut_for_test()
            .push(turn_of(TurnStatus::Streaming));
    });
    assert_eq!(rig.hold(), Some(HeldTurn::NextAfter(None)));

    // A publish that moves no turn input does not release it either.
    rig.publish(|session| session.live_mut().set_mode("plan"));
    assert_eq!(rig.hold(), Some(HeldTurn::NextAfter(None)));

    rig.publish(|session| {
        session.turns_mut_for_test().clear();
        session
            .turns_mut_for_test()
            .push(turn_of(TurnStatus::Finalized));
    });
    assert_eq!(rig.hold(), None);
}

fn turn_of(status: TurnStatus) -> Turn {
    Turn::Assistant(AssistantTurn::for_test(status, chrono::Utc::now(), vec![]))
}

#[test]
fn a_reply_settling_with_the_session_unchanged_keeps_the_hold_over_an_open_turn() {
    let mut rig = Rig::new();
    rig.publish(|session| {
        session
            .turns_mut_for_test()
            .push(turn_of(TurnStatus::Streaming))
    });
    rig.dispatch(UiAction::Turn(TurnAction::Hold(Some(HeldTurn::NextAfter(
        None,
    )))));
    rig.settle_reply_to(|agent| agent.cancel(None));

    rig.observe();

    assert_eq!(rig.hold(), Some(HeldTurn::NextAfter(None)));
}

#[test]
fn a_refused_cancel_releases_the_hold_over_a_turn_that_keeps_running() {
    let mut rig = Rig::new();
    rig.publish(|session| {
        session
            .turns_mut_for_test()
            .push(turn_of(TurnStatus::Streaming))
    });
    rig.dispatch(UiAction::Turn(TurnAction::Hold(Some(HeldTurn::NextAfter(
        None,
    )))));
    assert!(rig.agent.borrow_mut().cancel(None));
    rig.sent.try_recv().unwrap();
    rig.answer(Reply::Rejected {
        reason: Rejection::TurnMoved,
    });

    rig.observe();

    assert_eq!(rig.hold(), None);
}

#[test]
fn a_reply_settling_with_the_session_unchanged_releases_a_hold_over_a_finalized_turn() {
    let mut rig = Rig::new();
    rig.publish(|session| {
        session
            .turns_mut_for_test()
            .push(turn_of(TurnStatus::Finalized))
    });
    rig.dispatch(UiAction::Turn(TurnAction::Hold(Some(HeldTurn::NextAfter(
        None,
    )))));
    rig.observe();
    assert_eq!(
        rig.hold(),
        Some(HeldTurn::NextAfter(None)),
        "nothing moved, so nothing is released"
    );
    rig.settle_reply_to(|agent| agent.cancel(None));

    rig.observe();

    assert_eq!(rig.hold(), None);
}

#[test]
fn a_reply_settling_in_the_frame_of_an_unrelated_publish_releases_the_hold() {
    let mut rig = Rig::new();
    rig.publish(|session| {
        session
            .turns_mut_for_test()
            .push(turn_of(TurnStatus::Finalized))
    });
    rig.dispatch(UiAction::Turn(TurnAction::Hold(Some(HeldTurn::NextAfter(
        None,
    )))));
    rig.observe();
    assert_eq!(rig.hold(), Some(HeldTurn::NextAfter(None)));
    rig.settle_reply_to(|agent| agent.cancel(None));

    rig.publish(|session| {
        apply_decider(session, |s| {
            s.replace_todos(vec![miso_core::todo::TodoItem {
                content: "unrelated".into(),
                status: miso_core::todo::TodoStatus::Todo,
            }])
        })
        .unwrap();
    });

    assert_eq!(rig.hold(), None);
}

#[test]
fn the_lost_link_error_stays_shown() {
    use miso_ui_store::turn::{SessionTurnMemo, TurnSummary, shown_turn};
    let mut rig = Rig::new();
    rig.publish(|session| {
        session
            .turns_mut_for_test()
            .push(turn_of(TurnStatus::Streaming))
    });
    rig.composer.borrow_mut().edit("draft", 5);
    assert!(rig.agent.borrow_mut().cancel(None));
    rig.sent.try_recv().unwrap();
    rig.disconnect();
    // The frame pins what the lost link left, then notices the Agent is gone.
    rig.observe();
    agent_closed(&rig.agent, &rig.ui, &rig.composer, &Shared::default());
    let shown = |rig: &Rig| {
        let state = rig.ui.borrow().select(|state| state.turn.clone());
        shown_turn(&rig.agent.borrow(), &state, &mut SessionTurnMemo::default()).summary
    };
    // A Client shows the error its lost link left in the Session.
    let before = shown(&rig);
    assert_eq!(
        before,
        TurnSummary::Error("lost the daemon: not connected".into())
    );
    rig.observe();

    assert_eq!(shown(&rig), before);
}

#[test]
fn an_outcome_reply_settling_lapses_an_interrupted_override_and_a_set_mode_reply_does_not() {
    use miso_ui_store::turn::TurnSummary;
    use miso_ui_store::turn::{SessionTurnMemo, shown_turn, write_turn};
    let shown = |rig: &Rig| {
        let state = rig.ui.borrow().select(|state| state.turn.clone());
        shown_turn(&rig.agent.borrow(), &state, &mut SessionTurnMemo::default()).summary
    };
    let mut rig = Rig::new();
    rig.publish(|_| {});
    write_turn(&rig.agent, &rig.ui, TurnSummary::Interrupted);
    rig.settle_reply_to(|agent| agent.set_mode("plan".into()));
    rig.observe();
    assert_eq!(shown(&rig), TurnSummary::Interrupted);

    rig.settle_reply_to(|agent| agent.cancel(None));
    rig.observe();

    assert_eq!(shown(&rig), TurnSummary::Idle);
}

#[test]
fn the_root_and_each_child_report_their_own_preparation_batch_once() {
    let mut rig = Rig::new();
    rig.publish(|_| {});
    assert_eq!(rig.notice(), None, "an empty batch reports nothing");

    rig.publish(|session| {
        session
            .live_mut()
            .set_preparation_failures(uuid::Uuid::new_v4(), batch("@root"))
    });
    assert_eq!(rig.notice().as_deref(), Some("@root: file not found"));

    rig.dispatch(UiAction::Turn(TurnAction::Notice(None)));
    let mut child = child_with_outcome(rig.fixture.live.session(), "general", None);
    child
        .live_mut()
        .set_preparation_failures(uuid::Uuid::new_v4(), batch("@child"));
    rig.publish_child(child);
    // Only the child's batch is new: the root's is not shown over it again.
    assert_eq!(rig.notice().as_deref(), Some("@child: file not found"));

    rig.dispatch(UiAction::Turn(TurnAction::Notice(None)));
    let child = child_with_outcome(rig.fixture.live.session(), "general", None);
    rig.publish_child(child);
    assert_eq!(rig.notice(), None, "neither batch is reported again");
}

#[test]
fn a_child_publish_with_no_failures_does_not_report_the_root_batch_again() {
    let mut rig = Rig::new();
    rig.publish(|_| {});
    rig.publish(|session| {
        session
            .live_mut()
            .set_preparation_failures(uuid::Uuid::new_v4(), batch("@root"))
    });
    assert_eq!(rig.notice().as_deref(), Some("@root: file not found"));

    rig.dispatch(UiAction::Turn(TurnAction::Notice(None)));
    // The children moved, so the preparation step runs; the root's batch is already reported.
    let child = child_with_outcome(rig.fixture.live.session(), "general", None);
    rig.publish_child(child);

    assert_eq!(rig.notice(), None);
}

#[test]
fn a_rejected_submission_is_not_recorded_in_history() {
    let mut rig = Rig::new();
    rig.publish(|_| {});
    rig.submit("rejected");
    rig.answer(Reply::Rejected {
        reason: Rejection::Blank,
    });

    rig.observe();

    assert_eq!(rig.draft(), "rejected");
    rig.composer.borrow_mut().edit("", 0);
    assert!(!rig.composer.borrow_mut().older(), "nothing was recorded");
}

#[test]
fn a_submission_answered_failed_clears_the_draft_can_be_recalled_and_shows_why() {
    let mut rig = Rig::new();
    rig.publish(|_| {});
    rig.submit("taken");
    rig.answer(Reply::Failed {
        message: "disk full".into(),
    });

    rig.observe();

    assert_eq!(rig.draft(), "", "the draft was taken like an acceptance");
    assert_eq!(rig.notice().as_deref(), Some("disk full"));
    assert!(awaiting(rig.agent.borrow().state()).is_none());
    assert!(rig.composer.borrow_mut().older());
    assert_eq!(rig.draft(), "taken");
}

#[test]
fn a_pure_ui_built_in_typed_in_the_composer_is_recorded_like_any_turn() {
    let mut rig = Rig::new();
    rig.publish(|_| {});
    rig.composer.borrow_mut().edit("/help", 5);

    assert!(send_submission(
        &rig.agent,
        &rig.ui,
        &Shared::default(),
        &rig.composer,
        "/help".into(),
        SubmissionSource::Composer {
            draft: "/help".into(),
            kind: miso_ui_store::composer::DraftKind::Prompt,
            agent: None,
        },
    ));

    assert_eq!(rig.draft(), "");
    assert!(rig.composer.borrow_mut().older());
    assert_eq!(rig.draft(), "/help");
}

#[test]
fn a_built_in_run_from_the_picker_leaves_the_draft_and_the_history_alone() {
    let mut rig = Rig::new();
    rig.publish(|_| {});
    rig.composer.borrow_mut().edit("fix the parser", 14);

    assert!(send_submission(
        &rig.agent,
        &rig.ui,
        &Shared::default(),
        &rig.composer,
        "/help".into(),
        SubmissionSource::Picker,
    ));

    assert_eq!(rig.sent(), vec![], "a pure-UI built-in sends nothing");
    assert_eq!(rig.draft(), "fix the parser");
    assert!(rig.ui.borrow().select(picker_open).is_some());
    assert!(
        !rig.composer.borrow_mut().older(),
        "the built-in is not history"
    );
}

#[test]
fn the_agent_going_away_quits_on_an_empty_draft_or_a_quit_and_always_shows_the_error_keeping_the_draft()
 {
    for (draft, quits) in [("", true), ("/quit", true), ("keep me", false)] {
        let mut rig = Rig::new();
        rig.publish(|_| {});
        rig.composer.borrow_mut().edit(draft, draft.len());
        let turn = Shared::default();
        rig.disconnect();
        // The frame pins what the lost link left, then notices the Agent is gone.
        rig.observe();

        agent_closed(&rig.agent, &rig.ui, &rig.composer, &turn);

        assert_eq!(rig.ui.borrow().select(quit), quits, "{draft:?}");
        assert_eq!(
            rig.composer.borrow().draft().to_string(),
            draft,
            "{draft:?}: the draft is not discarded"
        );
        // A Client shows the error its lost link left in the Session.
        assert_eq!(
            selected_turn(&rig.agent, &rig.ui, &turn).summary,
            TurnSummary::Error("lost the daemon: not connected".into()),
            "{draft:?}"
        );
    }
}

#[test]
fn the_agent_going_away_does_not_quit_while_main_s_draft_is_parked_behind_a_subagent_view() {
    let mut rig = Rig::new();
    rig.publish(|_| {});
    rig.composer.borrow_mut().edit("keep me", 7);
    rig.composer.borrow_mut().view(Some(Uuid::new_v4()));
    assert_eq!(rig.composer.borrow().draft().to_string(), "");
    let turn = Shared::default();
    rig.disconnect();
    rig.observe();

    agent_closed(&rig.agent, &rig.ui, &rig.composer, &turn);

    assert!(
        !rig.ui.borrow().select(quit),
        "main's unsent draft is parked, not discarded"
    );
}

#[test]
fn the_agent_going_away_shows_the_lost_link_over_an_error_already_shown() {
    let mut rig = Rig::new();
    rig.publish(|_| {});
    rig.submit("keep me");
    rig.answer(Reply::Rejected {
        reason: Rejection::NotIdle,
    });
    rig.observe();
    let turn = Shared::default();
    let before = selected_turn(&rig.agent, &rig.ui, &turn).summary;
    assert!(
        matches!(&before, TurnSummary::Error(text) if text.contains("finish or stop the current turn first"))
    );
    rig.disconnect();
    rig.observe();
    let lost = selected_turn(&rig.agent, &rig.ui, &turn).summary;
    assert_eq!(
        lost,
        TurnSummary::Error("lost the daemon: not connected".into())
    );

    agent_closed(&rig.agent, &rig.ui, &rig.composer, &turn);

    assert_eq!(selected_turn(&rig.agent, &rig.ui, &turn).summary, lost);
    assert!(!rig.ui.borrow().select(quit));
}

#[test]
fn the_agent_going_away_ends_the_wait_for_a_submission_and_is_handled_once() {
    let mut rig = Rig::new();
    rig.publish(|_| {});
    rig.submit("hello");
    assert!(awaiting(rig.agent.borrow().state()).is_some());
    let turn = Shared::default();
    rig.disconnect();
    rig.observe();

    agent_closed(&rig.agent, &rig.ui, &rig.composer, &turn);

    assert!(awaiting(rig.agent.borrow().state()).is_none());
    assert_eq!(
        rig.composer.borrow().draft().to_string(),
        "hello",
        "the unsent draft is kept"
    );
    rig.composer.borrow_mut().edit("", 0);
    agent_closed(&rig.agent, &rig.ui, &rig.composer, &turn);
    assert!(
        !rig.ui.borrow().select(quit),
        "a later frame does nothing more"
    );
}

pub(super) fn batch(token: &str) -> Vec<miso_core::protocol::PreparationFailure> {
    vec![miso_core::protocol::PreparationFailure {
        token: token.into(),
        reason: miso_core::protocol::PreparationFailureReason::MissingFile,
    }]
}

#[test]
fn a_decision_the_agent_did_not_apply_tells_the_user_why_once() {
    let mut rig = Rig::new();
    let mut item = None;
    rig.publish(|session| {
        let (mut waiting, ids) = miso_ui_store::test_support::approving(1);
        waiting.set_id_for_test(session.id());
        *session = waiting;
        item = Some(ids[0]);
    });
    let (item, root) = (item.unwrap(), rig.fixture.live.session().id());
    for (reason, wording) in [
        (
            Rejection::AlreadyDecided,
            "that call was already decided and can no longer be changed",
        ),
        (
            Rejection::NotWaiting,
            "that call is no longer waiting for a decision",
        ),
        (
            Rejection::RulesRefused,
            "the rules for this call could not be added: the decision was not applied",
        ),
    ] {
        assert!(
            rig.agent
                .borrow_mut()
                .decide(item, Decision::Approve { note: None })
        );
        rig.sent.try_recv().unwrap();
        rig.sent.reply_to_prompt(
            root,
            item,
            Reply::Rejected {
                reason: reason.clone(),
            },
        );
        rig.observe();
        assert_eq!(rig.notice().as_deref(), Some(wording));

        // The reply settled once: the next frames do not tell it again.
        rig.dispatch(UiAction::Turn(TurnAction::Notice(None)));
        rig.observe();
        assert_eq!(rig.notice(), None, "{reason:?}");
    }
}

/// `count` questions are asked and the first is answered; returns the root and the question ids.
fn answer_first_of(rig: &mut Rig, count: usize) -> (uuid::Uuid, Vec<uuid::Uuid>) {
    let mut ids = Vec::new();
    rig.publish(|session| {
        let (mut asked, asked_ids) = miso_ui_store::test_support::asking(count);
        asked.set_id_for_test(session.id());
        *session = asked;
        ids = asked_ids;
    });
    let root = rig.fixture.live.session().id();
    let answered = rig.agent.borrow_mut().reply(QuestionResponse {
        id: QuestionId {
            session_id: root,
            tool_item_id: ids[0],
        },
        reply: QuestionReply::Declined {},
    });
    assert_eq!(answered, ReplyOutcome::Sent);
    rig.sent.try_recv().unwrap();
    (root, ids)
}

#[test]
fn a_question_reply_the_agent_did_not_apply_is_told_unless_that_question_is_the_one_shown() {
    let mut rig = Rig::new();
    let (root, ids) = answer_first_of(&mut rig, 2);

    // The second question is on screen now, so the first one coming back is told.
    assert_eq!(
        shown_question_id(&rig.agent).map(|id| id.tool_item_id),
        Some(ids[1])
    );
    rig.sent.reply_to_prompt(
        root,
        ids[0],
        Reply::Rejected {
            reason: Rejection::QuestionFailed("disk full".into()),
        },
    );
    rig.observe();
    assert_eq!(
        rig.notice().as_deref(),
        Some("the answer was not applied: disk full")
    );

    // A lone question stays the one shown, so its prompt shows the failure and no notice repeats it.
    let mut rig = Rig::new();
    let (root, ids) = answer_first_of(&mut rig, 1);
    rig.sent.reply_to_prompt(
        root,
        ids[0],
        Reply::Rejected {
            reason: Rejection::QuestionFailed("disk full".into()),
        },
    );
    rig.observe();
    assert_eq!(rig.notice(), None);
    assert_eq!(
        question_failure(rig.agent.borrow().state(), ids[0]),
        Some("disk full")
    );
}

mod restorations;
