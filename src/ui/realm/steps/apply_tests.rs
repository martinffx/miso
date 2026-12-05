//! The steps driven through real stores and a real Live Session: what a publish does to the
//! stores and the Commands it sends. Asserted through selectors, never private fields.

use super::*;
use crate::agent::protocol::{
    Action, AgentError, Decision, Outcome, QuestionId, QuestionResponse, Reply,
};
use crate::agent::question::QuestionReply;
use crate::agent::types::event::Rejection;
use crate::agent::types::{AssistantTurn, Item, ToolItem, Turn, TurnStatus, UserMessage};
use crate::agent::types::{apply_decider, apply_model};
use crate::ui::realm::submit::send_submission;
use crate::ui::store::agent::SubmissionSource;
use crate::ui::store::agent::{
    ReplyOutcome, awaiting, is_awaiting, pending_model, question_failure,
};
use crate::ui::store::test_support::{LiveFixture, accepted};
use crate::ui::store::turn::{TurnAction, TurnSummary};
use crate::ui::store::ui::{PickerRequest, UiAction, config_open, picker_open, quit};

pub(super) struct Rig {
    fixture: LiveFixture,
    pub(super) agent: Shared<AgentStore>,
    pub(super) ui: Shared<UiStore>,
    composer: Shared<ComposerStore>,
    observed: Option<Session>,
    sent: crate::ui::store::test_support::ActionReceiver,
}

impl Rig {
    pub(super) fn new() -> Self {
        let fixture = LiveFixture::new();
        let (tx, sent) = crate::ui::store::test_support::command_channel();
        let agent = Shared::new(AgentStore::new(fixture.view.clone(), tx));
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
        self.fixture.live.edit_for_test(change);
        self.observe()
    }

    /// The Agent starts another Session.
    fn publish_new_session(&mut self) -> bool {
        let fresh = Session::default();
        self.fixture
            .live
            .edit_for_test(|current| current.live_mut().reset_for_new_session());
        self.fixture.live.publish_for_test(&fresh);
        self.observe()
    }

    /// What a frame does with the Session: the steps, then the shown-prompt step that follows
    /// them when the keys are derived.
    pub(super) fn observe(&mut self) -> bool {
        let refocus = observe(&mut self.observed, &self.agent, &self.ui, &self.composer);
        shown_prompt(&self.agent, &self.ui);
        refocus
    }

    /// Types `text` and submits it as the Composer does; returns the submission id.
    fn submit(&mut self, text: &str) -> uuid::Uuid {
        self.composer.borrow_mut().edit(text, text.len());
        let source = SubmissionSource::Composer { draft: text.into() };
        let id = self.agent.borrow_mut().submit(text.into(), source).unwrap();
        self.sent.try_recv().unwrap();
        id
    }

    fn draft(&self) -> String {
        self.composer.borrow().draft().to_string()
    }

    fn notice(&self) -> Option<String> {
        self.ui.borrow().select(|state| state.turn.notice.clone())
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

    fn hold(&self) -> Option<usize> {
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

fn rejected_turn(session: &mut Session, text: &str) {
    let id = apply_decider(session, |s| {
        s.create_pending_user_turn(UserMessage::new(text))
    })
    .unwrap();
    apply_decider(session, |s| s.reject_user_turn(id)).unwrap();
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
    rig.dispatch(UiAction::Turn(TurnAction::Notice(Some("kept".into()))));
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
    rig.dispatch(UiAction::Turn(TurnAction::Notice(Some("old".into()))));
    rig.dispatch(UiAction::Turn(TurnAction::Hold(Some(0))));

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
    rig.submit("/provider");

    rig.publish(asking);
    rig.accept(Outcome::Providers(vec![]));

    assert_eq!(rig.ui.borrow().select(picker_open), None);
}

#[test]
fn restored_turns_land_ahead_of_the_draft_and_are_acknowledged_once() {
    let mut rig = Rig::new();
    rig.publish(|_| {});
    rig.composer.borrow_mut().edit("next", 4);

    rig.publish(|session| rejected_turn(session, "old"));

    assert_eq!(rig.draft(), "old\n\nnext");
    let acks = rig
        .sent()
        .into_iter()
        .filter(|command| matches!(command, Action::AcknowledgeRestoration { .. }))
        .count();
    assert_eq!(acks, 1);
    rig.publish(|session| session.live_mut().set_mode("plan"));
    assert_eq!(rig.draft(), "old\n\nnext");
    assert_eq!(rig.sent(), vec![], "no second acknowledgement");
}

#[test]
fn a_settling_publish_clears_the_draft_before_its_restorations_land() {
    let mut rig = Rig::new();
    rig.publish(|_| {});
    rig.submit("hello");

    rig.fixture
        .live
        .edit_for_test(|session| rejected_turn(session, "old"));
    rig.accept(Outcome::UserTurn);

    assert_eq!(rig.draft(), "old", "settle first, then restore");
    let acks = rig
        .sent()
        .into_iter()
        .filter(|command| matches!(command, Action::AcknowledgeRestoration { .. }))
        .count();
    assert_eq!(acks, 1, "acknowledged in the publish that accepts");
}

#[test]
fn restorations_wait_while_a_submission_awaits_and_land_after_it_settles() {
    let mut rig = Rig::new();
    rig.publish(|_| {});
    rig.submit("hello");

    rig.publish(|session| rejected_turn(session, "old"));
    assert_eq!(rig.draft(), "hello", "held while awaiting");
    rig.accept(Outcome::UserTurn);

    assert_eq!(rig.draft(), "old");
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
fn a_preparation_failure_is_shown_once_per_batch() {
    let mut rig = Rig::new();
    rig.publish(|_| {});
    let failures = || {
        vec![crate::agent::protocol::PreparationFailure {
            token: "@missing".into(),
            reason: crate::agent::protocol::PreparationFailureReason::MissingFile,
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
    let other: crate::config::ModelId = "openai/other".parse().unwrap();
    let startup = Some(other.provider());
    rig.agent.borrow_mut().set_model(other.clone(), startup);
    rig.sent();
    assert!(pending_model(rig.agent.borrow().state()).is_some());

    rig.publish(|session| {
        session
            .live_mut()
            .set_error(AgentError::Other("rejected".into()))
    });
    assert!(pending_model(rig.agent.borrow().state()).is_none());

    rig.agent.borrow_mut().set_model(other, startup);
    rig.publish(|session| session.live_mut().set_mode("plan"));
    assert!(
        pending_model(rig.agent.borrow().state()).is_some(),
        "the handled error does not clear a newer pick"
    );
}

#[test]
fn a_repeated_identical_agent_error_drops_the_pending_model_again() {
    use crate::agent::types::LiveChange;
    let mut rig = Rig::new();
    rig.publish(|_| {});
    let other: crate::config::ModelId = "openai/other".parse().unwrap();
    let startup = Some(other.provider());
    let refuse = |session: &mut Session| {
        *session = session.apply_live(&LiveChange::Error(Some(AgentError::Other(
            "finish the turn first".into(),
        ))));
    };

    for _ in 0..2 {
        rig.agent.borrow_mut().set_model(other.clone(), startup);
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
    rig.dispatch(UiAction::Turn(TurnAction::Hold(Some(0))));

    // The Agent drains the cancelled stream: the turn inputs move, the turn is still open.
    rig.publish(|session| {
        session.turns_mut_for_test().clear();
        session
            .turns_mut_for_test()
            .push(turn_of(TurnStatus::Streaming));
    });
    assert_eq!(rig.hold(), Some(0));

    // A publish that moves no turn input does not release it either.
    rig.publish(|session| session.live_mut().set_mode("plan"));
    assert_eq!(rig.hold(), Some(0));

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
    rig.dispatch(UiAction::Turn(TurnAction::Hold(Some(0))));
    rig.settle_reply_to(|agent| agent.cancel(None));

    rig.observe();

    assert_eq!(rig.hold(), Some(0));
}

#[test]
fn a_refused_cancel_releases_the_hold_over_a_turn_that_keeps_running() {
    let mut rig = Rig::new();
    rig.publish(|session| {
        session
            .turns_mut_for_test()
            .push(turn_of(TurnStatus::Streaming))
    });
    rig.dispatch(UiAction::Turn(TurnAction::Hold(Some(0))));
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
    rig.dispatch(UiAction::Turn(TurnAction::Hold(Some(0))));
    rig.observe();
    assert_eq!(rig.hold(), Some(0), "nothing moved, so nothing is released");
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
    rig.dispatch(UiAction::Turn(TurnAction::Hold(Some(0))));
    rig.observe();
    assert_eq!(rig.hold(), Some(0));
    rig.settle_reply_to(|agent| agent.cancel(None));

    rig.publish(|session| {
        apply_decider(session, |s| {
            s.replace_todos(vec![crate::agent::todo::TodoItem {
                content: "unrelated".into(),
                status: crate::agent::todo::TodoStatus::Todo,
            }])
        })
        .unwrap();
    });

    assert_eq!(rig.hold(), None);
}

#[test]
fn a_reply_that_arrives_after_the_link_closed_does_not_lapse_the_closed_link_error() {
    use crate::ui::store::agent::AGENT_COMMAND_CHANNEL_CLOSED_ERROR;
    use crate::ui::store::turn::{SessionTurnMemo, TurnSummary, shown_turn};
    let mut rig = Rig::new();
    rig.publish(|session| {
        session
            .turns_mut_for_test()
            .push(turn_of(TurnStatus::Streaming))
    });
    rig.composer.borrow_mut().edit("draft", 5);
    assert!(rig.agent.borrow_mut().cancel(None));
    rig.sent.try_recv().unwrap();
    let held = rig.sent.last_request_id().unwrap();
    drop(rig.fixture.live);

    agent_closed(&rig.agent, &rig.ui, &rig.composer, &Shared::default());
    rig.sent.reply_to(
        held,
        Reply::Failed {
            message: "late".into(),
        },
    );
    observe(&mut rig.observed, &rig.agent, &rig.ui, &rig.composer);

    let state = rig.ui.borrow().select(|state| state.turn.clone());
    let shown = shown_turn(&rig.agent.borrow(), &state, &mut SessionTurnMemo::default()).summary;
    assert_eq!(
        shown,
        TurnSummary::Error(AGENT_COMMAND_CHANNEL_CLOSED_ERROR.into())
    );
}

#[test]
fn an_outcome_reply_settling_lapses_an_interrupted_override_and_a_set_mode_reply_does_not() {
    use crate::ui::store::turn::TurnSummary;
    use crate::ui::store::turn::{SessionTurnMemo, shown_turn, write_turn};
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
    rig.publish(|session| {
        let mut child = Session::default();
        child
            .live_mut()
            .set_preparation_failures(uuid::Uuid::new_v4(), batch("@child"));
        session.live_mut().put_child(child);
    });
    // Only the child's batch is new: the root's is not shown over it again.
    assert_eq!(rig.notice().as_deref(), Some("@child: file not found"));

    rig.dispatch(UiAction::Turn(TurnAction::Notice(None)));
    rig.publish(|session| session.live_mut().put_child(Session::default()));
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
    rig.publish(|session| session.live_mut().put_child(Session::default()));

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
            draft: "/help".into()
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
fn a_restoration_held_while_a_submission_awaits_lands_ahead_of_the_draft_when_it_is_rejected() {
    let mut rig = Rig::new();
    rig.publish(|_| {});
    rig.submit("new draft");
    rig.publish(|session| rejected_turn(session, "old"));
    assert_eq!(rig.draft(), "new draft", "held while awaiting");

    rig.answer(Reply::Rejected {
        reason: Rejection::NotIdle,
    });
    rig.observe();

    assert_eq!(rig.draft(), "old\n\nnew draft");
}

#[test]
fn the_agent_going_away_quits_on_an_empty_draft_or_a_quit_and_shows_the_error_on_any_other() {
    for (draft, quits) in [("", true), ("/quit", true), ("keep me", false)] {
        let mut rig = Rig::new();
        rig.publish(|_| {});
        rig.composer.borrow_mut().edit(draft, draft.len());
        let turn = Shared::default();
        drop(rig.fixture.live);

        agent_closed(&rig.agent, &rig.ui, &rig.composer, &turn);

        assert_eq!(rig.ui.borrow().select(quit), quits, "{draft:?}");
        assert_eq!(
            rig.composer.borrow().draft().to_string(),
            draft,
            "{draft:?}: the draft is not discarded"
        );
        let shown = selected_turn(&rig.agent, &rig.ui, &turn).summary;
        if quits {
            assert_ne!(
                shown,
                TurnSummary::Error(AGENT_COMMAND_CHANNEL_CLOSED_ERROR.into())
            );
        } else {
            assert_eq!(
                shown,
                TurnSummary::Error(AGENT_COMMAND_CHANNEL_CLOSED_ERROR.into())
            );
        }
    }
}

#[test]
fn the_agent_going_away_keeps_an_error_already_shown() {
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
    drop(rig.fixture.live);

    agent_closed(&rig.agent, &rig.ui, &rig.composer, &turn);

    assert_eq!(selected_turn(&rig.agent, &rig.ui, &turn).summary, before);
    assert!(!rig.ui.borrow().select(quit));
}

#[test]
fn the_agent_going_away_ends_the_wait_for_a_submission_and_is_handled_once() {
    let mut rig = Rig::new();
    rig.publish(|_| {});
    rig.submit("hello");
    assert!(awaiting(rig.agent.borrow().state()).is_some());
    let turn = Shared::default();
    drop(rig.fixture.live);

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

pub(super) fn batch(token: &str) -> Vec<crate::agent::protocol::PreparationFailure> {
    vec![crate::agent::protocol::PreparationFailure {
        token: token.into(),
        reason: crate::agent::protocol::PreparationFailureReason::MissingFile,
    }]
}

#[test]
fn a_decision_the_agent_did_not_apply_tells_the_user_why_once() {
    let mut rig = Rig::new();
    let mut item = None;
    rig.publish(|session| {
        let (mut waiting, ids) = crate::ui::store::test_support::approving(1);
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
        let (mut asked, asked_ids) = crate::ui::store::test_support::asking(count);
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
