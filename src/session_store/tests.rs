use super::*;
use crate::agent::types::{Turn, UserMessage, UserTurn, UserTurnStatus};
use chrono::Duration;
use std::path::Path;

fn session_record(updated_at: DateTime<Utc>) -> SessionRecord {
    let created_at = updated_at - Duration::seconds(5);
    let mut session = Session::default();
    let turn_id = session
        .create_pending_user_turn(UserMessage::new("hello"))
        .unwrap();
    let _ = session.mark_user_turn_ready(turn_id);
    let turn_ids = session.select_ready_user_turns();
    let _ = session.mark_submitting_user_turns_done(&turn_ids);
    session.start_assistant_turn().unwrap();
    session.append_response_text("world");
    session.finalize_assistant_turn().unwrap();

    SessionRecord::new(
        crate::session_store::test_origin(),
        Some("feat/session-storage".to_string()),
        created_at,
        updated_at,
        session,
    )
}

fn project() -> Project {
    Project::from_cwd(Path::new("/tmp/projects/miso")).unwrap()
}

fn delegated_session(parent: Uuid) -> Session {
    use crate::agent::types::{AssignmentProvenance, DelegatedAssignment, DelegationMetadata};
    Session::delegated(
        Default::default(),
        DelegationMetadata::new(
            parent,
            "spawn-1".into(),
            "general".into(),
            None,
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "Inspect the code".into(),
            },
            "Inspection".into(),
        ),
    )
}

const OLD_FORMAT_SESSION: &str = include_str!("fixtures/old_format_session.json");

fn origin_at(root: &str) -> crate::project::SessionOrigin {
    crate::project::SessionOrigin::new(root.into(), format!("{root}/sub").into()).unwrap()
}

fn record_with_origin(
    origin: crate::project::SessionOrigin,
    updated_at: DateTime<Utc>,
) -> SessionRecord {
    SessionRecord {
        origin,
        ..session_record(updated_at)
    }
}

mod children_and_validation;
mod file_safety;
mod first_write_sync;
mod old_format;
mod origins;
mod record_contents;
mod record_lookup;
mod writing;
