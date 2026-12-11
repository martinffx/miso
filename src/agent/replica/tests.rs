use super::*;
use crate::agent::live_session::attach::SessionUpdate;
use crate::agent::protocol::AgentError;
use crate::agent::todo::{TodoItem, TodoStatus};
use crate::agent::types::event::{LiveDelta, SessionEvent, SessionField};
use crate::agent::types::{AssistantTurn, Item, LiveChange, Turn, TurnHeader, TurnStatus};
use crate::identity::Same;
use crate::session_store::log::LogLine;
use chrono::Utc;
use uuid::Uuid;

fn line(seq: Seq, event: SessionEvent) -> LogLine {
    LogLine {
        seq,
        at: Utc::now(),
        request_id: None,
        event,
        end: true,
    }
}

fn todos(texts: &[&str]) -> SessionEvent {
    SessionEvent::SessionSet(SessionField::Todos(
        texts
            .iter()
            .map(|text| TodoItem {
                content: (*text).to_owned(),
                status: TodoStatus::Todo,
            })
            .collect(),
    ))
}

fn todo_texts(session: &Session) -> Vec<String> {
    session
        .todos()
        .iter()
        .map(|todo| todo.content.clone())
        .collect()
}

fn replica() -> Replica {
    Replica::new(0, Session::default())
}

fn committed(replica: &mut Replica, lines: Vec<LogLine>) {
    replica
        .apply(&SessionUpdate::Committed(lines))
        .expect("the lines fold");
}

fn live(replica: &mut Replica, change: LiveChange) {
    replica
        .apply(&SessionUpdate::Live {
            after_seq: replica.seq(),
            change,
        })
        .expect("a live change applies");
}

#[test]
fn it_holds_the_session_and_seq_it_starts_from() {
    let mut session = Session::default();
    session = session.fold(&todos(&["first"])).unwrap();

    let replica = Replica::new(4, session.clone());

    assert_eq!(replica.seq(), 4);
    assert!(replica.session().same(&session));
}

#[test]
fn committed_lines_fold_into_the_copy() {
    let mut replica = replica();

    committed(
        &mut replica,
        vec![line(1, todos(&["a"])), line(2, todos(&["a", "b"]))],
    );

    assert_eq!(todo_texts(replica.session()), ["a", "b"]);
    assert_eq!(replica.seq(), 2);
}

#[test]
fn a_line_already_folded_is_ignored() {
    let mut replica = replica();
    committed(&mut replica, vec![line(1, todos(&["a"]))]);
    let before = replica.session().clone();

    committed(&mut replica, vec![line(1, todos(&["other"]))]);

    assert!(before.same(replica.session()));
    assert_eq!(todo_texts(replica.session()), ["a"]);
    assert_eq!(replica.seq(), 1);
}

#[test]
fn only_the_lines_past_seq_fold() {
    let mut replica = replica();
    committed(&mut replica, vec![line(1, todos(&["a"]))]);

    committed(
        &mut replica,
        vec![line(1, todos(&["old"])), line(2, todos(&["a", "b"]))],
    );

    assert_eq!(todo_texts(replica.session()), ["a", "b"]);
    assert_eq!(replica.seq(), 2);
}

#[test]
fn a_live_delta_streams_into_the_copy() {
    let mut replica = replica();
    let (turn_id, item_id) = (Uuid::new_v4(), Uuid::new_v4());
    let deltas = [
        LiveDelta::AssistantTurnStarted {
            turn_id,
            started_at: Utc::now(),
        },
        LiveDelta::TextChunk {
            item_id,
            text: "hel".into(),
        },
        LiveDelta::TextChunk {
            item_id,
            text: "lo".into(),
        },
    ];

    for delta in deltas {
        replica
            .apply(&SessionUpdate::Delta {
                after_seq: 0,
                delta,
            })
            .expect("a delta streams");
    }

    let turn = replica
        .session()
        .turns()
        .back()
        .expect("the assistant turn started");
    assert_eq!(turn.id(), turn_id);
    let texts: Vec<String> = turn
        .as_assistant()
        .expect("an assistant turn")
        .items()
        .iter()
        .filter_map(|item| match &**item {
            Item::Response(response) => Some(response.text().into_owned()),
            _ => None,
        })
        .collect();
    assert_eq!(texts, ["hello"]);
    assert_eq!(replica.seq(), 0);
}

#[test]
fn a_live_change_applies_to_the_live_state() {
    let mut replica = replica();

    live(&mut replica, LiveChange::Mode("plan".into()));
    live(
        &mut replica,
        LiveChange::Error(Some(AgentError::Other("boom".into()))),
    );

    assert_eq!(replica.session().live().mode(), "plan");
    assert_eq!(
        replica
            .session()
            .live()
            .error()
            .map(|error| error.to_string()),
        Some("boom".into())
    );
}

#[test]
fn lines_that_do_not_fold_need_an_attach_and_change_nothing() {
    let mut replica = replica();
    committed(&mut replica, vec![line(1, todos(&["a"]))]);
    let before = replica.session().clone();

    let result = replica.apply(&SessionUpdate::Committed(vec![
        line(2, todos(&["b"])),
        line(
            3,
            SessionEvent::TurnRemoved {
                turn_id: Uuid::new_v4(),
            },
        ),
    ]));

    assert!(result.is_err());
    assert!(before.same(replica.session()));
    assert_eq!(replica.seq(), 1);
}

#[test]
fn a_delta_that_does_not_apply_needs_an_attach_and_changes_nothing() {
    let mut replica = replica();
    let before = replica.session().clone();

    // Text for an item of a turn that never started.
    let result = replica.apply(&SessionUpdate::Delta {
        after_seq: 0,
        delta: LiveDelta::TextChunk {
            item_id: Uuid::new_v4(),
            text: "lost".into(),
        },
    });

    assert!(result.is_err());
    assert!(before.same(replica.session()));
}

#[test]
fn an_update_that_changes_nothing_keeps_the_session() {
    let mut replica = replica();
    committed(&mut replica, vec![line(1, todos(&["a"]))]);
    live(&mut replica, LiveChange::Mode("plan".into()));
    let before = replica.session().clone();

    // The same checklist again, a new line; the same mode again.
    committed(&mut replica, vec![line(2, todos(&["a"]))]);
    live(&mut replica, LiveChange::Mode("plan".into()));

    assert!(before.same(replica.session()));
}

fn upsert(turn: &Turn) -> SessionEvent {
    SessionEvent::TurnUpserted {
        turn: TurnHeader::from(turn),
        after: None,
    }
}

fn assistant(status: TurnStatus) -> Turn {
    Turn::Assistant(AssistantTurn::for_test(status, Utc::now(), vec![]))
}

#[test]
fn a_batch_that_folds_line_by_line_but_ends_invalid_needs_an_attach_and_changes_nothing() {
    let mut replica = replica();
    let first = assistant(TurnStatus::Streaming);
    committed(&mut replica, vec![line(1, upsert(&first))]);
    let before = replica.session().clone();

    // Each line folds; the batch leaves a second active assistant turn.
    let result = replica.apply(&SessionUpdate::Committed(vec![
        line(2, todos(&["a"])),
        line(3, upsert(&assistant(TurnStatus::AwaitingToolResponse))),
    ]));

    assert!(result.is_err());
    assert!(before.same(replica.session()));
    assert_eq!(replica.seq(), 1);
}

#[test]
fn a_batch_invalid_mid_way_but_valid_at_the_end_folds() {
    let mut replica = replica();
    let first = assistant(TurnStatus::Streaming);
    committed(&mut replica, vec![line(1, upsert(&first))]);

    // After line 2 two turns are active; line 3 removes the first.
    committed(
        &mut replica,
        vec![
            line(2, upsert(&assistant(TurnStatus::AwaitingToolResponse))),
            line(
                3,
                SessionEvent::TurnRemoved {
                    turn_id: first.id(),
                },
            ),
        ],
    );

    assert_eq!(replica.session().turns().len(), 1);
    assert_eq!(replica.seq(), 3);
}
