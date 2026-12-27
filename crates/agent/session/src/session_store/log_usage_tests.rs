use super::*;
use crate::session_store::test_origin;
use miso_core::provider::types::{MicroUsd, TokenCounts};
use miso_core::types::{CallCost, CallUsage, ContextFill, SessionUsage};

fn billed(cost: u64) -> CallUsage {
    CallUsage {
        tokens: TokenCounts::default(),
        cost: CallCost::Billed(MicroUsd(cost)),
        context: ContextFill {
            used: 0,
            window: None,
        },
    }
}

#[test]
fn a_created_snapshot_that_carries_usage_agrees_with_the_folded_events() {
    let carried = Session::default()
        .update(&SessionEvent::UsageRecorded {
            usage: billed(5),
            model: None,
        })
        .unwrap();
    assert_eq!(carried.usage().cost, MicroUsd(5));
    let created = SessionEvent::Created {
        id: carried.id(),
        kind: carried.kind().clone(),
        origin: test_origin(),
        branch: None,
        created_at: Utc::now(),
        session: Box::new(carried),
    };
    let child = SessionUsage {
        cost: MicroUsd(3),
        ..Default::default()
    };
    let events = vec![
        created,
        SessionEvent::UsageRecorded {
            usage: billed(7),
            model: None,
        },
        SessionEvent::UsageAbsorbed { usage: child },
    ];
    let live = events
        .iter()
        .fold(Session::default(), |s, e| s.update(e).unwrap());
    assert_eq!(live.usage().cost, MicroUsd(15));

    let dir = tempfile::tempdir().unwrap();
    let path = dir
        .path()
        .join("sessions")
        .join("project")
        .join("log.jsonl");
    let (mut log, _) = SessionLog::open_writer(&path, Uuid::nil(), &test_origin()).unwrap();
    log.append(None, events).unwrap();
    log.flush().unwrap();
    drop(log);
    let replayed = SessionLog::open_writer(&path, Uuid::nil(), &test_origin())
        .unwrap()
        .1
        .unwrap();
    assert_eq!(replayed.usage(), live.usage());
}

#[test]
fn rows_by_model_survive_replay_and_an_old_line_without_a_model_loads() {
    let old: SessionEvent = serde_json::from_str(
        r#"{"type":"UsageRecorded","usage":{"tokens":{"input":10,"cached":0,"output":2},"cost":{"Billed":4},"context":{"used":12,"window":null}}}"#,
    )
    .unwrap();
    let model = |id: &str| Some(id.parse().unwrap());
    let created = Session::default();
    let events = vec![
        SessionEvent::Created {
            id: created.id(),
            kind: created.kind().clone(),
            origin: test_origin(),
            branch: None,
            created_at: Utc::now(),
            session: Box::new(created),
        },
        old,
        SessionEvent::UsageRecorded {
            usage: billed(5),
            model: model("openai/gpt-a"),
        },
        SessionEvent::UsageRecorded {
            usage: billed(7),
            model: model("openai/gpt-b"),
        },
    ];

    let dir = tempfile::tempdir().unwrap();
    let path = dir
        .path()
        .join("sessions")
        .join("project")
        .join("log.jsonl");
    let (mut log, _) = SessionLog::open_writer(&path, Uuid::nil(), &test_origin()).unwrap();
    log.append(None, events).unwrap();
    log.flush().unwrap();
    drop(log);
    let replayed = SessionLog::open_writer(&path, Uuid::nil(), &test_origin())
        .unwrap()
        .1
        .unwrap();

    let usage = replayed.usage();
    let rows: Vec<_> = usage
        .by_model
        .iter()
        .map(|row| (row.model.to_string(), row.cost.0))
        .collect();
    assert_eq!(
        rows,
        [("openai/gpt-a".into(), 5), ("openai/gpt-b".into(), 7)]
    );
    assert_eq!(usage.unattributed().unwrap().tokens.input, 10);
    assert_eq!(usage.unattributed().unwrap().cost, MicroUsd(4));
}
