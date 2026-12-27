use crate::agent::types::event::SessionEvent;
use crate::agent::types::{
    AgentColor, AssignmentProvenance, CallSettings, DelegatedAssignment, DelegatedMessageStatus,
    DelegatedMessageTurn, DelegationMetadata, MessageContent, Session, Turn,
};
use crate::project::SessionOrigin;
use crate::session_store::log::{SessionLog, read_log};
use chrono::Utc;
use uuid::Uuid;

fn subagent_of(root: &Session) -> Session {
    Session::delegated(
        CallSettings::default(),
        DelegationMetadata::new(
            root.id(),
            "spawn-1".into(),
            "general".into(),
            Some(AgentColor::Cyan),
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "Inspect".into(),
            },
            "Inspection".into(),
        ),
    )
}

fn text(text: &str) -> MessageContent {
    MessageContent::Text(text.into())
}

fn message(session: &Session, id: Uuid) -> DelegatedMessageTurn {
    session
        .turns()
        .iter()
        .find_map(|turn| match &**turn {
            Turn::DelegatedMessage(message) if message.id() == id => Some(message.clone()),
            _ => None,
        })
        .expect("the message is held")
}

#[test]
fn it_round_trips_through_the_session_log_in_each_state() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir
        .path()
        .join("sessions")
        .join("project")
        .join("log.jsonl");
    let origin = SessionOrigin::new("/work".into(), "/work/src".into()).unwrap();
    let mut live = Session::default();
    let child = subagent_of(&live);
    let created = SessionEvent::Created {
        id: live.id(),
        kind: live.kind().clone(),
        origin: origin.clone(),
        branch: None,
        created_at: Utc::now(),
        session: Box::new(live.clone()),
    };
    let (sent, held, refused) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let (mut log, _) = SessionLog::open_writer(&path, Uuid::nil(), &origin).unwrap();
    log.append(None, vec![created]).unwrap();
    for (id, content) in [
        (sent, text("one")),
        (held, MessageContent::Stop),
        (refused, text("three")),
    ] {
        let decided = live.record_delegated_message(id, &child, content);
        log.append(Some(id), decided.events().to_vec()).unwrap();
        for event in decided.events() {
            live = live.update(event).unwrap();
        }
    }
    for (id, delivery) in [
        (sent, DelegatedMessageStatus::Delivered),
        (
            refused,
            DelegatedMessageStatus::NotDelivered {
                reason: "no such Subagent".into(),
            },
        ),
    ] {
        let decided = live.settle_delegated_message(id, delivery);
        log.append(Some(id), decided.events().to_vec()).unwrap();
        for event in decided.events() {
            live = live.update(event).unwrap();
        }
    }
    log.flush().unwrap();
    drop(log);

    let (_log, replayed) = SessionLog::open_writer(&path, Uuid::nil(), &origin).unwrap();
    let replayed = replayed.expect("the log holds a Session");

    assert_eq!(
        replayed.durable_value().unwrap(),
        live.durable_value().unwrap()
    );
    assert_eq!(
        message(&replayed, sent).delivery(),
        &DelegatedMessageStatus::Delivered
    );
    assert_eq!(
        message(&replayed, held).delivery(),
        &DelegatedMessageStatus::Sending
    );
    assert!(matches!(
        message(&replayed, refused).delivery(),
        DelegatedMessageStatus::NotDelivered { reason } if reason == "no such Subagent"
    ));
    let lines = read_log(&path).unwrap();
    assert_eq!(lines.len(), 6);
    assert_eq!(lines[1].request_id, Some(sent));
}
