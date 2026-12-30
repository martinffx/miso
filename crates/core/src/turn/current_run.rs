use crate::types::{InterruptCause, ResultDeliveryState, Turn, TurnId, TurnStatus};
use chrono::{DateTime, Utc};
use std::sync::Arc;

/// The turns since the Session was last idle: the Current Run. Once an Assistant Turn is Finalized
/// or Interrupted, a User Turn started or a Delegated Result delivered at or after its end shows the
/// Session went idle, and ends the run; an open Assistant Turn never does. `first` and `started_at`
/// are the run's first User or Assistant Turn (an Assistant Turn when a result or a command run
/// while idle woke the Session), so steering, which appends to the run, moves neither. A Delegated
/// Result, Delegated Message, Summary Turn or settled User Shell Call (Recorded, Submitting or Done)
/// never starts or joins a run. A Delegated Result that steered a turn keeps the run going, unless
/// it is back to Pending with nothing to deliver it. `assistant` is the run's open Assistant Turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CurrentRun {
    pub first: TurnId,
    pub started_at: DateTime<Utc>,
    pub assistant: Option<TurnId>,
}

impl CurrentRun {
    pub fn of(turns: &imbl::Vector<Arc<Turn>>) -> Option<Self> {
        let mut run: Option<Self> = None;
        // When the run's latest Assistant Turn ended, until a turn joins or ends the run.
        let mut ended: Option<DateTime<Utc>> = None;
        let mut steered = false;
        for turn in turns {
            let (at, joins) = match &**turn {
                Turn::Assistant(assistant) => {
                    let (id, started_at) = (turn.id(), assistant.started_at());
                    let run = run.get_or_insert(Self {
                        first: id,
                        started_at,
                        assistant: None,
                    });
                    steered = assistant.interrupt_cause() == Some(InterruptCause::Steering);
                    (run.assistant, ended) = match assistant.status() {
                        TurnStatus::Finalized | TurnStatus::Interrupted => {
                            (None, assistant.ended_at().or(Some(started_at)))
                        }
                        TurnStatus::Streaming | TurnStatus::AwaitingToolResponse => {
                            (Some(id), None)
                        }
                    };
                    continue;
                }
                Turn::User(user) => (user.started_at(), !user.holds_settled_user_shell_call()),
                Turn::DelegatedResult(result) => {
                    // One that was there before the turn ended is what steered it.
                    if steered
                        && result.attribution().delivery != ResultDeliveryState::Pending
                        && ended.is_some_and(|end| result.delivered_at() < end)
                    {
                        ended = None;
                    }
                    (result.delivered_at(), false)
                }
                Turn::DelegatedMessage(_) | Turn::Summary(_) => continue,
            };
            if ended.is_some_and(|end| at >= end) {
                run = None;
                ended = None;
            }
            if joins {
                ended = None;
                run.get_or_insert(Self {
                    first: turn.id(),
                    started_at: at,
                    assistant: None,
                });
            }
        }
        if ended.is_some() { None } else { run }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::turn::SessionTurn;
    use crate::types::{Session, UserTurnStatus};
    use uuid::Uuid;

    /// A Session whose turns are `turns`, oldest first.
    fn session_of(turns: Vec<Turn>) -> Session {
        let mut session = Session::default();
        for turn in turns {
            session.turns_mut_for_test().push(turn);
        }
        session
    }

    fn at(secs: i64) -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::from_timestamp(1_700_000_000 + secs, 0).unwrap()
    }

    fn user(at: chrono::DateTime<chrono::Utc>, status: UserTurnStatus) -> (Turn, uuid::Uuid) {
        let id = Uuid::new_v4();
        let turn = crate::types::UserTurn::for_test(id, at, &["hi"], status);
        (Turn::User(turn), id)
    }

    fn assistant(status: TurnStatus, at: chrono::DateTime<chrono::Utc>) -> (Turn, uuid::Uuid) {
        let turn = crate::types::AssistantTurn::for_test(status, at, vec![]);
        let id = Turn::Assistant(turn.clone()).id();
        (Turn::Assistant(turn), id)
    }

    /// A finished Assistant Turn that started at `started` and ended at `ended`, as the loop
    /// dates one.
    fn finished(
        status: TurnStatus,
        started: chrono::DateTime<chrono::Utc>,
        ended: chrono::DateTime<chrono::Utc>,
    ) -> Turn {
        let mut turn = crate::types::AssistantTurn::for_test(status, ended, vec![]);
        turn.set_started_at_for_test(started);
        Turn::Assistant(turn)
    }

    #[test]
    fn a_delegated_message_neither_starts_ends_nor_joins_a_run() {
        use crate::types::{DelegatedMessageStatus, DelegatedMessageTurn, MessageContent};
        let message = || {
            Turn::DelegatedMessage(DelegatedMessageTurn::for_test(
                MessageContent::Stop,
                DelegatedMessageStatus::Sending,
            ))
        };
        let (first, id) = user(at(0), UserTurnStatus::Done);
        let (open, open_id) = assistant(TurnStatus::Streaming, at(1));
        let session = session_of(vec![first, open, message()]);
        assert_eq!(
            SessionTurn::of(&session).current,
            Some(CurrentRun {
                first: id,
                started_at: at(0),
                assistant: Some(open_id)
            })
        );
        let session = session_of(vec![
            user(at(0), UserTurnStatus::Done).0,
            assistant(TurnStatus::Finalized, at(1)).0,
            message(),
        ]);
        assert_eq!(SessionTurn::of(&session).current, None);
        assert_eq!(SessionTurn::of(&session_of(vec![message()])).current, None);
    }

    #[test]
    fn no_turns_and_a_finished_or_interrupted_run_have_no_current_run() {
        assert_eq!(SessionTurn::of(&Session::default()).current, None);
        for status in [TurnStatus::Finalized, TurnStatus::Interrupted] {
            let session = session_of(vec![
                user(at(0), UserTurnStatus::Done).0,
                assistant(status, at(1)).0,
            ]);
            assert_eq!(SessionTurn::of(&session).current, None, "{status:?}");
        }
    }

    #[test]
    fn a_submission_after_a_finished_run_starts_the_current_run() {
        for status in [UserTurnStatus::Pending, UserTurnStatus::Submitting] {
            let (new_user, id) = user(at(10), status);
            let session = session_of(vec![
                user(at(0), UserTurnStatus::Done).0,
                assistant(TurnStatus::Finalized, at(1)).0,
                new_user,
            ]);
            assert_eq!(
                SessionTurn::of(&session).current,
                Some(CurrentRun {
                    first: id,
                    started_at: at(10),
                    assistant: None
                })
            );
        }
    }

    #[test]
    fn streaming_after_the_user_turn_is_done_keeps_the_run_start() {
        let (first, first_id) = user(at(10), UserTurnStatus::Done);
        let (streaming, streaming_id) = assistant(TurnStatus::Streaming, at(11));
        let session = session_of(vec![
            user(at(0), UserTurnStatus::Done).0,
            assistant(TurnStatus::Finalized, at(1)).0,
            first,
            streaming,
        ]);
        assert_eq!(
            SessionTurn::of(&session).current,
            Some(CurrentRun {
                first: first_id,
                started_at: at(10),
                assistant: Some(streaming_id)
            })
        );
    }

    #[test]
    fn steering_mid_stream_does_not_move_the_run_start() {
        let (first, first_id) = user(at(10), UserTurnStatus::Done);
        let (awaiting, awaiting_id) = assistant(TurnStatus::AwaitingToolResponse, at(11));
        let session = session_of(vec![
            first,
            awaiting,
            user(at(20), UserTurnStatus::Pending).0,
        ]);
        assert_eq!(
            SessionTurn::of(&session).current,
            Some(CurrentRun {
                first: first_id,
                started_at: at(10),
                assistant: Some(awaiting_id)
            })
        );
    }

    #[test]
    fn a_result_that_wakes_an_idle_session_starts_the_run_at_the_assistant_turn_it_wakes() {
        let (wake, wake_id) = assistant(TurnStatus::Streaming, at(30));
        let mut turns = vec![
            user(at(0), UserTurnStatus::Done).0,
            finished(TurnStatus::Finalized, at(1), at(3)),
            delegated_result(at(29)),
        ];
        assert_eq!(SessionTurn::of(&session_of(turns.clone())).current, None);
        turns.push(wake);
        assert_eq!(
            SessionTurn::of(&session_of(turns)).current,
            Some(CurrentRun {
                first: wake_id,
                started_at: at(30),
                assistant: Some(wake_id)
            })
        );
    }

    /// Nothing went idle: what came in did so before the finished turn ended, or the message it
    /// answers sits ahead of that turn.
    #[test]
    fn an_open_assistant_turn_keeps_the_run_that_never_went_idle() {
        let before_the_end = [
            vec![],
            vec![delegated_result(at(2))],
            vec![shell_turn(at(2), UserTurnStatus::Done)],
        ];
        for status in [TurnStatus::Interrupted, TurnStatus::Finalized] {
            for between in before_the_end.clone() {
                let (first, first_id) = user(at(0), UserTurnStatus::Done);
                let (answering, answering_id) = assistant(TurnStatus::Streaming, at(4));
                let mut turns = vec![first, finished(status, at(1), at(3))];
                turns.extend(between);
                turns.push(answering);
                assert_eq!(
                    SessionTurn::of(&session_of(turns)).current,
                    Some(CurrentRun {
                        first: first_id,
                        started_at: at(0),
                        assistant: Some(answering_id)
                    }),
                    "{status:?}"
                );
            }
        }
    }

    #[test]
    fn a_run_an_assistant_turn_began_keeps_its_start_once_that_turn_ends() {
        let between = [
            user(at(12), UserTurnStatus::Done).0,
            delegated_result(at(12)),
        ];
        for between in between {
            let woken = finished(TurnStatus::Interrupted, at(10), at(15));
            let woken_id = woken.id();
            let (answering, answering_id) = assistant(TurnStatus::Streaming, at(16));
            let session = session_of(vec![
                user(at(0), UserTurnStatus::Done).0,
                finished(TurnStatus::Finalized, at(1), at(3)),
                delegated_result(at(9)),
                woken,
                between,
                answering,
            ]);
            assert_eq!(
                SessionTurn::of(&session).current,
                Some(CurrentRun {
                    first: woken_id,
                    started_at: at(10),
                    assistant: Some(answering_id)
                })
            );
        }
    }

    #[test]
    fn a_command_run_while_idle_starts_the_run_at_the_assistant_turn_that_answers_it() {
        let (answering, answering_id) = assistant(TurnStatus::Streaming, at(31));
        let session = session_of(vec![
            user(at(0), UserTurnStatus::Done).0,
            finished(TurnStatus::Finalized, at(1), at(3)),
            shell_turn(at(30), UserTurnStatus::Done),
            answering,
        ]);
        assert_eq!(
            SessionTurn::of(&session).current,
            Some(CurrentRun {
                first: answering_id,
                started_at: at(31),
                assistant: Some(answering_id)
            })
        );
    }

    fn delegated_result(at: chrono::DateTime<chrono::Utc>) -> Turn {
        use crate::types::{
            DelegatedResultTurn, ResultAttribution, ResultDeliveryState, RunOutcome,
        };
        Turn::DelegatedResult(DelegatedResultTurn::for_test(
            Uuid::new_v4(),
            at,
            ResultAttribution {
                child_session_id: Uuid::new_v4(),
                definition: "general".into(),
                color: None,
                label: "Inspector".into(),
                assignment_number: 0,
                outcome: RunOutcome::Completed {
                    response: "done".into(),
                },
                delivery: ResultDeliveryState::Pending,
            },
        ))
    }

    fn summary(at: chrono::DateTime<chrono::Utc>) -> Turn {
        Turn::Summary(crate::types::SummaryTurn::for_test(at, "earlier"))
    }

    #[test]
    fn a_pending_delegated_result_after_a_finished_turn_is_not_a_run() {
        let session = session_of(vec![
            user(at(0), UserTurnStatus::Done).0,
            assistant(TurnStatus::Finalized, at(1)).0,
            delegated_result(at(2)),
        ]);
        assert_eq!(SessionTurn::of(&session).current, None);
    }

    #[test]
    fn a_delegated_result_before_the_waking_assistant_turn_does_not_start_the_run() {
        let (wake, wake_id) = assistant(TurnStatus::Streaming, at(30));
        let session = session_of(vec![
            user(at(0), UserTurnStatus::Done).0,
            assistant(TurnStatus::Finalized, at(1)).0,
            delegated_result(at(2)),
            wake,
        ]);
        assert_eq!(
            SessionTurn::of(&session).current,
            Some(CurrentRun {
                first: wake_id,
                started_at: at(30),
                assistant: Some(wake_id)
            })
        );
    }

    #[test]
    fn a_summary_turn_mid_run_changes_nothing() {
        let (first, first_id) = user(at(10), UserTurnStatus::Done);
        let (streaming, streaming_id) = assistant(TurnStatus::Streaming, at(11));
        let session = session_of(vec![first, summary(at(5)), streaming, summary(at(12))]);
        assert_eq!(
            SessionTurn::of(&session).current,
            Some(CurrentRun {
                first: first_id,
                started_at: at(10),
                assistant: Some(streaming_id)
            })
        );
        let finished = session_of(vec![
            user(at(0), UserTurnStatus::Done).0,
            assistant(TurnStatus::Finalized, at(1)).0,
            summary(at(2)),
        ]);
        assert_eq!(SessionTurn::of(&finished).current, None);
    }

    #[test]
    fn steering_a_streaming_assistant_turn_does_not_move_the_run_start() {
        let (first, first_id) = user(at(10), UserTurnStatus::Done);
        let (streaming, streaming_id) = assistant(TurnStatus::Streaming, at(11));
        let session = session_of(vec![
            first,
            streaming,
            user(at(20), UserTurnStatus::Pending).0,
        ]);
        assert_eq!(
            SessionTurn::of(&session).current,
            Some(CurrentRun {
                first: first_id,
                started_at: at(10),
                assistant: Some(streaming_id)
            })
        );
    }

    #[test]
    fn an_answered_steer_keeps_the_run_whichever_way_the_turn_ended() {
        for status in [TurnStatus::Interrupted, TurnStatus::Finalized] {
            let (first, first_id) = user(at(0), UserTurnStatus::Done);
            // The steer starts after the finished turn started and before it ended.
            let (answering, answering_id) = assistant(TurnStatus::Streaming, at(4));
            let session = session_of(vec![
                first,
                finished(status, at(1), at(3)),
                user(at(2), UserTurnStatus::Done).0,
                answering,
            ]);
            assert_eq!(
                SessionTurn::of(&session).current,
                Some(CurrentRun {
                    first: first_id,
                    started_at: at(0),
                    assistant: Some(answering_id)
                }),
                "{status:?}"
            );
        }
    }

    /// A User Turn holding a Completed user-context `shell` Tool Item: a settled User Shell Call.
    fn shell_turn(at: chrono::DateTime<chrono::Utc>, status: UserTurnStatus) -> Turn {
        use crate::types::{
            ToolItem, ToolItemOrigin, ToolItemStatus, UserTurn, fixture_tool_result,
        };
        let tool = ToolItem::fixture(
            "shell",
            r#"{"command":"ls"}"#,
            ToolItemStatus::Completed,
            Some(fixture_tool_result(ToolItemStatus::Completed, "OUT".into())),
        )
        .with_origin(ToolItemOrigin::user_context("user-shell"));
        Turn::User(UserTurn::for_test(Uuid::new_v4(), at, &["!ls"], status).with_tool_item(tool))
    }

    #[test]
    fn a_settled_user_shell_call_starts_no_run_and_leaves_a_run_alone() {
        for status in [
            UserTurnStatus::Recorded,
            UserTurnStatus::Submitting,
            UserTurnStatus::Done,
        ] {
            let recorded = |secs| shell_turn(at(secs), status);
            let idle = session_of(vec![recorded(0)]);
            assert_eq!(SessionTurn::of(&idle).current, None, "{status:?}");

            let finished = session_of(vec![
                user(at(0), UserTurnStatus::Done).0,
                assistant(TurnStatus::Finalized, at(1)).0,
                recorded(2),
            ]);
            assert_eq!(SessionTurn::of(&finished).current, None, "{status:?}");

            let (first, first_id) = user(at(10), UserTurnStatus::Done);
            let (streaming, streaming_id) = assistant(TurnStatus::Streaming, at(11));
            let running = session_of(vec![first, streaming, recorded(12)]);
            assert_eq!(
                SessionTurn::of(&running).current,
                Some(CurrentRun {
                    first: first_id,
                    started_at: at(10),
                    assistant: Some(streaming_id)
                }),
                "{status:?}"
            );

            let (next, next_id) = user(at(21), UserTurnStatus::Pending);
            let after = session_of(vec![
                user(at(0), UserTurnStatus::Done).0,
                assistant(TurnStatus::Finalized, at(1)).0,
                recorded(2),
                next,
            ]);
            assert_eq!(
                SessionTurn::of(&after).current,
                Some(CurrentRun {
                    first: next_id,
                    started_at: at(21),
                    assistant: None
                }),
                "{status:?}"
            );
        }
    }

    #[test]
    fn a_submission_after_a_finished_turn_starts_a_new_run_at_that_turn() {
        // Submitted the instant the turn ended: not queued during it.
        let (later, later_id) = user(at(3), UserTurnStatus::Done);
        let (answering, answering_id) = assistant(TurnStatus::Streaming, at(4));
        let session = session_of(vec![
            user(at(0), UserTurnStatus::Done).0,
            finished(TurnStatus::Finalized, at(1), at(3)),
            later,
            answering,
        ]);
        assert_eq!(
            SessionTurn::of(&session).current,
            Some(CurrentRun {
                first: later_id,
                started_at: at(3),
                assistant: Some(answering_id)
            })
        );
    }
}
