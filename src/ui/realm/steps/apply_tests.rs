//! The steps driven through real stores and a real Live Session: what a publish does to the
//! stores and the Commands it sends. Asserted through selectors, never private fields.

use super::*;
use crate::agent::protocol::DecisionRejection;
use crate::agent::protocol::{AcceptedSubmission, Action, AgentError, Builtin, UiPicker};
use crate::agent::types::{AssistantTurn, Item, ToolItem, Turn, TurnStatus, UserMessage};
use crate::agent::types::{PromptFailure, PromptKey};
use crate::agent::types::{apply_decider, apply_model};
use crate::ui::store::agent::SubmissionSource;
use crate::ui::store::agent::{awaiting, is_awaiting, pending_model};
use crate::ui::store::test_support::LiveFixture;
use crate::ui::store::turn::{TurnAction, TurnSummary};
use crate::ui::store::ui::{PickerRequest, UiAction, permissions_open, picker_open, quit};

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
        self.sent.reply_to(
            id,
            crate::agent::protocol::Reply::Rejected {
                reason: crate::agent::types::event::Rejection::Blank,
            },
        );
    }

    fn hold(&self) -> Option<usize> {
        self.ui.borrow().select(|state| state.turn.hold)
    }

    fn sent(&mut self) -> Vec<Action> {
        std::iter::from_fn(|| self.sent.try_recv().ok()).collect()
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
    let id = rig.submit("hello");

    let refocus = rig.publish(|session| {
        session
            .live_mut()
            .set_submission(id, Ok(AcceptedSubmission::UserTurn))
    });

    assert!(refocus);
    assert_eq!(rig.draft(), "");
    assert!(rig.composer.borrow_mut().older(), "the draft is in history");
    assert!(awaiting(rig.agent.borrow().state()).is_none());
}

#[test]
fn an_edited_draft_survives_the_acceptance_of_what_was_sent() {
    let mut rig = Rig::new();
    rig.publish(|_| {});
    let id = rig.submit("hello");
    rig.composer.borrow_mut().edit("hello again", 11);

    rig.publish(|session| {
        session
            .live_mut()
            .set_submission(id, Ok(AcceptedSubmission::UserTurn))
    });

    assert_eq!(rig.draft(), "hello again");
}

#[test]
fn a_rejected_submission_shows_the_failure_and_keeps_the_draft() {
    let mut rig = Rig::new();
    rig.publish(|_| {});
    let id = rig.submit("hello");

    rig.publish(|session| {
        session
            .live_mut()
            .set_submission(id, Err(AgentError::Other("no".into())))
    });

    assert_eq!(rig.draft(), "hello");
    assert!(rig.notice().unwrap().contains("no"));
    assert!(
        awaiting(rig.agent.borrow().state()).is_none(),
        "a failed outcome ends the wait"
    );
}

#[test]
fn a_failed_outcome_for_another_submission_leaves_the_wait_alone() {
    let mut rig = Rig::new();
    rig.publish(|_| {});
    let id = rig.submit("hello");

    rig.publish(|session| {
        session
            .live_mut()
            .set_submission(uuid::Uuid::new_v4(), Err(AgentError::Other("other".into())))
    });

    assert!(is_awaiting(rig.agent.borrow().state(), id));
    assert_eq!(rig.draft(), "hello");
    assert_eq!(rig.notice(), None);
}

#[test]
fn a_builtin_outcome_opens_a_picker_the_permissions_panel_or_quits() {
    for (builtin, check) in [
        (
            Builtin::OpenPicker(UiPicker::Themes),
            (|rig: &Rig| rig.ui.borrow().select(picker_open).is_some()) as fn(&Rig) -> bool,
        ),
        (Builtin::OpenPermissions, |rig| {
            rig.ui.borrow().select(permissions_open)
        }),
        (Builtin::Exit, |rig| rig.ui.borrow().select(quit)),
    ] {
        let mut rig = Rig::new();
        rig.publish(|_| {});
        let id = rig.submit("/builtin");
        let refocus = rig.publish(|session| {
            session
                .live_mut()
                .set_submission(id, Ok(AcceptedSubmission::Builtin(builtin.clone())))
        });
        assert!(check(&rig), "{builtin:?}");
        assert!(refocus, "{builtin:?}");
    }
}

#[test]
fn accepting_clear_clears_the_draft_and_sends_no_command() {
    let mut rig = Rig::new();
    rig.publish(|_| {});
    let id = rig.submit("/clear");

    rig.publish(|session| {
        session
            .live_mut()
            .set_submission(id, Ok(AcceptedSubmission::Builtin(Builtin::NewSession)))
    });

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
    let id = rig.submit("/theme");

    rig.publish(|session| {
        asking(session);
        session.live_mut().set_submission(
            id,
            Ok(AcceptedSubmission::Builtin(Builtin::OpenPicker(
                UiPicker::Themes,
            ))),
        )
    });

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
    let id = rig.submit("hello");

    rig.publish(|session| {
        rejected_turn(session, "old");
        session
            .live_mut()
            .set_submission(id, Ok(AcceptedSubmission::UserTurn));
    });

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
    let id = rig.submit("hello");

    rig.publish(|session| rejected_turn(session, "old"));
    assert_eq!(rig.draft(), "hello", "held while awaiting");
    rig.publish(|session| {
        session
            .live_mut()
            .set_submission(id, Ok(AcceptedSubmission::UserTurn))
    });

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

    rig.publish(|session| session.live_mut().set_preparation_failures(failures()));
    assert_eq!(rig.notice().as_deref(), Some("@missing: file not found"));

    rig.dispatch(UiAction::Turn(TurnAction::Notice(None)));
    rig.publish(|session| apply_model(session, "openai/other".parse().unwrap()));
    assert_eq!(rig.notice(), None, "the same batch is not reported again");

    rig.publish(|session| session.live_mut().set_preparation_failures(failures()));
    assert_eq!(rig.notice().as_deref(), Some("@missing: file not found"));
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
        crate::agent::protocol::Reply::Failed {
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

    rig.publish(|session| session.live_mut().set_preparation_failures(batch("@root")));
    assert_eq!(rig.notice().as_deref(), Some("@root: file not found"));

    rig.dispatch(UiAction::Turn(TurnAction::Notice(None)));
    rig.publish(|session| {
        let mut child = Session::default();
        child.live_mut().set_preparation_failures(batch("@child"));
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
    rig.publish(|session| session.live_mut().set_preparation_failures(batch("@root")));
    assert_eq!(rig.notice().as_deref(), Some("@root: file not found"));

    rig.dispatch(UiAction::Turn(TurnAction::Notice(None)));
    // The children moved, so the preparation step runs; the root's epoch is already reported.
    rig.publish(|session| session.live_mut().put_child(Session::default()));

    assert_eq!(rig.notice(), None);
}

#[test]
fn a_rejected_submission_is_not_recorded_in_history() {
    let mut rig = Rig::new();
    rig.publish(|_| {});
    let id = rig.submit("rejected");

    rig.publish(|session| {
        session
            .live_mut()
            .set_submission(id, Err(AgentError::Other("no".into())))
    });

    assert_eq!(rig.draft(), "rejected");
    rig.composer.borrow_mut().edit("", 0);
    assert!(!rig.composer.borrow_mut().older(), "nothing was recorded");
}

#[test]
fn an_accepted_built_in_typed_in_the_composer_is_recorded_like_any_turn() {
    let mut rig = Rig::new();
    rig.publish(|_| {});
    let id = rig.submit("/help");

    rig.publish(|session| {
        session.live_mut().set_submission(
            id,
            Ok(AcceptedSubmission::Builtin(Builtin::OpenPicker(
                UiPicker::Help,
            ))),
        )
    });

    assert_eq!(rig.draft(), "");
    assert!(rig.composer.borrow_mut().older());
    assert_eq!(rig.draft(), "/help");
}

#[test]
fn a_built_in_run_from_the_picker_leaves_the_draft_and_the_history_alone() {
    let mut rig = Rig::new();
    rig.publish(|_| {});
    rig.composer.borrow_mut().edit("fix the parser", 14);
    let id = rig
        .agent
        .borrow_mut()
        .submit("/help".into(), SubmissionSource::Picker)
        .unwrap();
    rig.sent();

    let refocus = rig.publish(|session| {
        session.live_mut().set_submission(
            id,
            Ok(AcceptedSubmission::Builtin(Builtin::OpenPicker(
                UiPicker::Help,
            ))),
        )
    });

    assert!(!refocus, "nothing of the draft settled");
    assert_eq!(rig.draft(), "fix the parser");
    assert!(rig.ui.borrow().select(picker_open).is_some());
    assert!(
        !rig.composer.borrow_mut().older(),
        "the built-in is not history"
    );
}

#[test]
fn a_restoration_held_while_a_submission_awaits_lands_ahead_of_the_draft_when_it_fails() {
    let mut rig = Rig::new();
    rig.publish(|_| {});
    let id = rig.submit("new draft");
    rig.publish(|session| rejected_turn(session, "old"));
    assert_eq!(rig.draft(), "new draft", "held while awaiting");

    rig.publish(|session| {
        session
            .live_mut()
            .set_submission(id, Err(AgentError::Other("disk full".into())))
    });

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
    let id = rig.submit("keep me");
    rig.publish(|session| {
        session
            .live_mut()
            .set_submission(id, Err(AgentError::Other("disk full".into())))
    });
    let turn = Shared::default();
    let before = selected_turn(&rig.agent, &rig.ui, &turn).summary;
    assert!(matches!(&before, TurnSummary::Error(text) if text.contains("disk full")));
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
    rig.publish(|_| {});
    for (reason, wording) in [
        (
            DecisionRejection::AlreadyDecided,
            "that call was already decided and can no longer be changed",
        ),
        (
            DecisionRejection::NotWaiting,
            "that call is no longer waiting for a decision",
        ),
        (
            DecisionRejection::RulesRefused,
            "the rules for this call could not be added: the decision was not applied",
        ),
    ] {
        rig.publish(|session| {
            let session_id = session.id();
            session.live_mut().fail_prompt(
                PromptKey {
                    session_id,
                    tool_item_id: uuid::Uuid::new_v4(),
                },
                PromptFailure::Decision(reason),
            )
        });
        assert_eq!(rig.notice().as_deref(), Some(wording));

        // The same failure is still published on the next frames: it is not told again.
        rig.dispatch(UiAction::Turn(TurnAction::Notice(None)));
        rig.observe();
        assert_eq!(rig.notice(), None, "{reason:?}");
    }
}

#[test]
fn a_question_reply_the_agent_did_not_apply_is_told_unless_that_question_is_the_one_shown() {
    let mut rig = Rig::new();
    let mut ids = Vec::new();
    rig.publish(|session| {
        let (mut asked, asked_ids) = crate::ui::store::test_support::asking(2);
        asked.set_id_for_test(session.id());
        *session = asked;
        ids = asked_ids;
    });
    let fail = |rig: &mut Rig, id| {
        rig.publish(|session| {
            let session_id = session.id();
            session.live_mut().fail_prompt(
                PromptKey {
                    session_id,
                    tool_item_id: id,
                },
                PromptFailure::Question(AgentError::Other("disk full".into())),
            )
        })
    };

    // The first question is on screen: its prompt shows the failure itself.
    fail(&mut rig, ids[0]);
    assert_eq!(rig.notice(), None);

    // The second is not: the user is told why it came back.
    fail(&mut rig, ids[1]);
    assert_eq!(
        rig.notice().as_deref(),
        Some("the answer was not applied: disk full")
    );
}
