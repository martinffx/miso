use super::*;
use crate::session_store::test_origin;
use chrono::Utc;
use miso_core::find::Match;
use miso_core::types::{
    AssistantTurn, Item, ResponseItem, Session, Turn, TurnHeader, TurnId, TurnStatus, UserTurn,
    UserTurnStatus,
};
use std::cell::Cell;
use std::io::Write as _;

/// A log of `commits` after its `Created` line, and `tail` written as it is.
fn log_of(commits: Vec<Vec<SessionEvent>>, tail: &str) -> tempfile::NamedTempFile {
    let session = Session::default();
    let created = SessionEvent::Created {
        id: session.id(),
        kind: session.kind().clone(),
        origin: test_origin(),
        branch: None,
        created_at: Utc::now(),
        session: Box::new(session),
    };
    let mut file = tempfile::NamedTempFile::new().unwrap();
    let mut seq = 0;
    for commit in std::iter::once(vec![created]).chain(commits) {
        let count = commit.len();
        for (index, event) in commit.into_iter().enumerate() {
            seq += 1;
            let line = LogLine {
                seq,
                at: Utc::now(),
                request_id: None,
                end: index + 1 == count,
                event,
            };
            serde_json::to_writer(&mut file, &line).unwrap();
            file.write_all(b"\n").unwrap();
        }
    }
    file.write_all(tail.as_bytes()).unwrap();
    file
}

fn query(text: &str) -> Query {
    Query::try_from(text.to_owned()).unwrap()
}

fn found(log: &tempfile::NamedTempFile, text: &str) -> Found {
    find(log.path(), &query(text), &|| false).unwrap().unwrap()
}

fn user(text: &str) -> Turn {
    Turn::User(UserTurn::for_test(
        TurnId::new_v4(),
        Utc::now(),
        &[text],
        UserTurnStatus::Done,
    ))
}

fn upsert(turn: &Turn, after: Option<TurnId>) -> SessionEvent {
    SessionEvent::TurnUpserted {
        turn: TurnHeader::from(turn),
        after,
    }
}

fn own(turn_id: TurnId, occurrence: usize) -> Match {
    Match {
        turn_id,
        item_id: None,
        occurrence,
    }
}

#[test]
fn an_item_logged_several_times_matches_once_in_its_latest_version() {
    let assistant = Turn::Assistant(AssistantTurn::for_test(
        TurnStatus::Finalized,
        Utc::now(),
        Vec::new(),
    ));
    let mut response = ResponseItem::for_test("needle needle needle");
    let mut versions = vec![vec![upsert(&assistant, None)]];
    for text in ["needle needle needle", "nothing", "one NEEDLE"] {
        let mut value = serde_json::to_value(&response).unwrap();
        value["text"] = serde_json::to_value(ResponseItem::for_test(text)).unwrap()["text"].clone();
        response = serde_json::from_value(value).unwrap();
        versions.push(vec![SessionEvent::ItemUpserted {
            turn_id: assistant.id(),
            after: None,
            item: Box::new(Item::Response(response.clone())),
        }]);
    }
    // A commit that never finished, and a torn line: a replay reads neither.
    let unfinished = serde_json::to_string(&LogLine {
        seq: 6,
        at: Utc::now(),
        request_id: None,
        end: false,
        event: upsert(&user("needle"), None),
    })
    .unwrap();
    let log = log_of(versions, &format!("{unfinished}\n{{\"seq\":7,\"needle"));

    let found = found(&log, "needle");

    assert_eq!(found.total, 1);
    assert_eq!(
        found.matches,
        [Match {
            turn_id: assistant.id(),
            item_id: Some(response.id()),
            occurrence: 0,
        }]
    );
}

#[test]
fn an_external_activity_matches_in_its_title_and_output_only() {
    let assistant = Turn::Assistant(AssistantTurn::for_test(
        TurnStatus::Finalized,
        Utc::now(),
        Vec::new(),
    ));
    let id = Uuid::new_v4();
    let activity = serde_json::json!({
        "id": id,
        "call_id": "needle",
        "title": "Read the needle",
        "status": "Completed",
        "output": "a needle",
    });
    let item = Item::External(serde_json::from_value(activity).unwrap());
    let upserted = SessionEvent::ItemUpserted {
        turn_id: assistant.id(),
        after: None,
        item: Box::new(item),
    };
    let log = log_of(vec![vec![upsert(&assistant, None)], vec![upserted]], "");

    let found = found(&log, "needle");

    let at = |occurrence| Match {
        turn_id: assistant.id(),
        item_id: Some(id),
        occurrence,
    };
    assert_eq!((found.total, found.matches), (2, vec![at(1), at(0)]));
}

#[test]
fn a_removed_turn_does_not_match() {
    let (kept, removed) = (user("needle kept"), user("needle removed"));
    let log = log_of(
        vec![
            vec![upsert(&kept, None)],
            vec![upsert(&removed, Some(kept.id()))],
            vec![SessionEvent::TurnRemoved {
                turn_id: removed.id(),
            }],
        ],
        "",
    );

    let found = found(&log, "needle");

    assert_eq!((found.total, found.matches), (1, vec![own(kept.id(), 0)]));
}

#[test]
fn over_a_thousand_matches_give_the_exact_total_and_the_newest_in_order() {
    let turns: Vec<Turn> = (0..3).map(|_| user(&"Straße ".repeat(600))).collect();
    // The second is logged last but stands between the others.
    let log = log_of(
        vec![
            vec![upsert(&turns[0], None)],
            vec![upsert(&turns[2], Some(turns[0].id()))],
            vec![upsert(&turns[1], Some(turns[0].id()))],
        ],
        "",
    );

    let found = found(&log, "strasse");

    assert_eq!(found.total, 1800);
    let newest: Vec<Match> = (0..600)
        .rev()
        .map(|occurrence| own(turns[2].id(), occurrence))
        .chain(
            (200..600)
                .rev()
                .map(|occurrence| own(turns[1].id(), occurrence)),
        )
        .collect();
    assert_eq!(found.matches, newest);
}

#[test]
fn a_cancelled_search_stops_at_the_line_it_is_on() {
    let turns = (0..100).map(|_| vec![upsert(&user("needle"), None)]);
    let log = log_of(turns.collect(), "");
    let asked = Cell::new(0);

    let found = find(log.path(), &query("needle"), &|| {
        asked.set(asked.get() + 1);
        asked.get() > 3
    })
    .unwrap();

    assert_eq!((found, asked.get()), (None, 4));
}
