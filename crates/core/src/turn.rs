//! What a Session says about its turn on its own: the turn summary and the Current Run, derived
//! and never stored.

use crate::identity::{Same, same_vec_by};
use crate::types::{Item, ReasoningItemStatus, Session, Turn, UserTurnStatus};
use std::sync::Arc;

mod current_run;
pub use current_run::CurrentRun;
mod live_end;
pub use live_end::{LiveEnd, live_end_start};

/// The turns of a Session as a memo key. Turns change only by copy-on-write, so the same
/// vector with the same turn pointers holds the same turns; anything else counts as changed.
pub struct SessionTurns(imbl::Vector<Arc<Turn>>);

impl SessionTurns {
    pub fn of(session: &Session) -> Self {
        Self(session.turns().clone())
    }

    /// `session_needs_tick_reprojection` for these turns, which are all it reads.
    pub fn need_tick_reprojection(&self) -> bool {
        turns_need_tick_reprojection(&self.0)
    }
}

impl Same for SessionTurns {
    fn same(&self, other: &Self) -> bool {
        same_vec_by(&self.0, &other.0, Arc::ptr_eq)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum TurnSummary {
    #[default]
    Idle,
    Streaming,
    AwaitingToolResponse,
    Interrupted,
    Error(String),
    /// A one-line success or progress notice, shown in the default style.
    Notice(String),
}

impl TurnSummary {
    /// The agent is working: a user turn is in flight or a tool response is awaited.
    pub fn is_active(&self) -> bool {
        matches!(self, Self::Streaming | Self::AwaitingToolResponse)
    }

    /// Replacing `self` with `next` ends active work, which is when files may have changed.
    /// A local error on an idle turn, or an error replacing an error, never started any work.
    pub fn ends_work_when_replaced_by(&self, next: &TurnSummary) -> bool {
        self.is_active() && !next.is_active()
    }
}

/// Whether a reasoning item is still running in `turns`.
pub fn turns_need_tick_reprojection(turns: &imbl::Vector<Arc<Turn>>) -> bool {
    turns.iter().any(|turn| match &**turn {
        Turn::Assistant(assistant) => assistant.items().iter().any(|item| {
            matches!(
                &**item,
                Item::Reasoning(thinking) if thinking.status() == ReasoningItemStatus::Running
            )
        }),
        Turn::User(_) | Turn::DelegatedResult(_) | Turn::DelegatedMessage(_) | Turn::Summary(_) => {
            false
        }
    })
}

/// What a Session says about the turn on its own.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SessionTurn {
    pub summary: TurnSummary,
    /// A user turn is still reading its referenced files; a running User Shell Call is not.
    pub materializing: bool,
    /// A Provider call is delivering Delegated Results and the model has not answered yet.
    pub delivering_results: bool,
    /// The Current Run, if there is one.
    pub current: Option<CurrentRun>,
}

/// Whether `session` is a Subagent whose Assignment has settled, so a User Turn it keeps loading
/// is no work in progress.
pub fn is_settled_delegation(session: &Session) -> bool {
    session
        .delegation()
        .is_some_and(|delegation| delegation.is_settled())
}

impl SessionTurn {
    pub fn of(session: &Session) -> Self {
        let user_turns = || {
            session.turns().iter().filter_map(|turn| match &**turn {
                Turn::User(user) => Some(user),
                _ => None,
            })
        };
        let settled_delegation = is_settled_delegation(session);
        let working = !settled_delegation
            && user_turns().any(|user| user.status() == UserTurnStatus::Materializing);
        let materializing = !settled_delegation && user_turns().any(|user| user.is_reading_files());
        let summary = if session.is_in_flight()
            || session.has_pending_user_turn()
            || session.has_submitting_user_turn()
            || session.is_result_steering()
            || working
        {
            TurnSummary::Streaming
        } else if session.has_active_assistant_turn() {
            TurnSummary::AwaitingToolResponse
        } else if session.last_turn_interrupted() {
            TurnSummary::Interrupted
        } else {
            TurnSummary::Idle
        };
        Self {
            summary,
            materializing,
            delivering_results: session.has_submitting_child_results(),
            current: CurrentRun::of(session.turns()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{TurnStatus, apply_decider};
    use uuid::Uuid;

    #[test]
    fn only_streaming_and_awaiting_are_active() {
        assert!(TurnSummary::Streaming.is_active());
        assert!(TurnSummary::AwaitingToolResponse.is_active());
        assert!(!TurnSummary::Idle.is_active());
        assert!(!TurnSummary::Interrupted.is_active());
        assert!(!TurnSummary::Error("boom".into()).is_active());
    }

    #[test]
    fn replacing_active_work_with_anything_else_ends_it() {
        for active in [TurnSummary::Streaming, TurnSummary::AwaitingToolResponse] {
            assert!(active.ends_work_when_replaced_by(&TurnSummary::Idle));
            assert!(active.ends_work_when_replaced_by(&TurnSummary::Interrupted));
            assert!(active.ends_work_when_replaced_by(&TurnSummary::Error("boom".into())));
        }
    }

    #[test]
    fn nothing_ends_unless_work_was_active_and_stops() {
        let streaming = TurnSummary::Streaming;
        assert!(!streaming.ends_work_when_replaced_by(&TurnSummary::AwaitingToolResponse));
        assert!(!streaming.ends_work_when_replaced_by(&TurnSummary::Streaming));
        // A local validation error on an idle turn never started any work.
        let idle = TurnSummary::Idle;
        assert!(!idle.ends_work_when_replaced_by(&TurnSummary::Error("too long".into())));
        let error = TurnSummary::Error("a".into());
        assert!(!error.ends_work_when_replaced_by(&TurnSummary::Error("b".into())));
        assert!(!error.ends_work_when_replaced_by(&TurnSummary::Idle));
        assert!(!TurnSummary::Interrupted.ends_work_when_replaced_by(&TurnSummary::Idle));
    }

    fn session_with_last_turn(status: crate::types::TurnStatus) -> Session {
        let mut session = Session::default();
        session
            .turns_mut_for_test()
            .push(Turn::Assistant(crate::types::AssistantTurn::for_test(
                status,
                chrono::Utc::now(),
                vec![],
            )));
        session
    }

    fn pending_user_session() -> (Session, uuid::Uuid) {
        let mut session = Session::default();
        let id = apply_decider(&mut session, |s| {
            s.create_pending_user_turn(crate::types::UserMessage::new("hello"))
        })
        .unwrap();
        (session, id)
    }

    #[test]
    fn a_session_says_what_its_own_turn_is_doing() {
        assert_eq!(
            SessionTurn::of(&Session::default()).summary,
            TurnSummary::Idle
        );
        assert_eq!(
            SessionTurn::of(&session_with_last_turn(TurnStatus::Interrupted)).summary,
            TurnSummary::Interrupted
        );
        assert_eq!(
            SessionTurn::of(&session_with_last_turn(TurnStatus::AwaitingToolResponse)).summary,
            TurnSummary::AwaitingToolResponse
        );
    }

    #[test]
    fn a_user_turn_the_agent_has_not_started_on_is_already_work() {
        // Before the provider starts, the loader must already show.
        let (pending, id) = pending_user_session();
        assert_eq!(SessionTurn::of(&pending).summary, TurnSummary::Streaming);

        let mut submitting = pending;
        apply_decider(&mut submitting, |s| s.mark_user_turn_ready(id)).unwrap();
        crate::types::apply_certain_decider(&mut submitting, |s| s.select_ready_user_turns());
        assert_eq!(SessionTurn::of(&submitting).summary, TurnSummary::Streaming);
    }

    #[test]
    fn a_running_user_shell_call_is_streaming_but_not_reading_files() {
        let mut session = Session::default();
        crate::types::apply_certain_decider(&mut session, |s| s.begin_user_shell_call("sleep 10"));
        let own = SessionTurn::of(&session);
        assert_eq!(own.summary, TurnSummary::Streaming);
        assert!(!own.materializing);
    }

    #[test]
    fn a_materializing_file_reference_turn_is_reading_files() {
        let (mut session, id) = pending_user_session();
        apply_decider(&mut session, |s| s.start_user_turn_materialization(id)).unwrap();
        let own = SessionTurn::of(&session);
        assert_eq!(own.summary, TurnSummary::Streaming);
        assert!(own.materializing);
    }

    fn delegated_session(settled: bool) -> Session {
        let mut session = Session::delegated(
            Default::default(),
            crate::types::DelegationMetadata::new(
                Uuid::new_v4(),
                "spawn".into(),
                "general".into(),
                None,
                crate::types::DelegatedAssignment {
                    provenance: crate::types::AssignmentProvenance::DelegatingAssistant,
                    text: "assignment".into(),
                },
                "general label".into(),
            ),
        );
        if settled {
            apply_decider(&mut session, |s| {
                s.settle_delegation(crate::types::RunOutcome::Cancelled {
                    incomplete_response: String::new(),
                })
            })
            .unwrap();
        }
        session
    }

    fn materializing_turn(mut session: Session) -> Session {
        let id = apply_decider(&mut session, |s| {
            s.create_pending_user_turn(crate::types::UserMessage::new("see @notes.txt"))
        })
        .unwrap();
        apply_decider(&mut session, |s| s.start_user_turn_materialization(id)).unwrap();
        session
    }

    #[test]
    fn a_settled_subagents_kept_loading_turn_is_not_streaming() {
        let unsettled = materializing_turn(delegated_session(false));
        assert_eq!(
            SessionTurn::of(&unsettled).summary,
            TurnSummary::Streaming,
            "an open Assignment is still working"
        );

        let settled = materializing_turn(delegated_session(true));
        assert_ne!(
            SessionTurn::of(&settled).summary,
            TurnSummary::Streaming,
            "a settled Subagent holding a kept loading turn is not working"
        );
    }
}
