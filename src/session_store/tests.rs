use super::*;
use crate::agent::types::apply_certain_decider;
use crate::agent::types::{Turn, UserMessage, UserTurn, UserTurnStatus};
use crate::agent::types::{apply_decider, apply_response_text, apply_start_assistant_turn};
use chrono::Duration;
use std::path::Path;

fn session_record(updated_at: DateTime<Utc>) -> StoredSession {
    let created_at = updated_at - Duration::seconds(5);
    let mut session = Session::default();
    let turn_id = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("hello"))
    })
    .unwrap();
    let _ = apply_decider(&mut session, |s| s.mark_user_turn_ready(turn_id));
    let turn_ids = apply_certain_decider(&mut session, |s| s.select_ready_user_turns());
    let _ = apply_decider(&mut session, |s| {
        s.mark_submitting_user_turns_done(&turn_ids)
    });
    apply_start_assistant_turn(&mut session).unwrap();
    apply_response_text(&mut session, "world").unwrap();
    apply_decider(&mut session, |s| s.finalize_assistant_turn()).unwrap();

    StoredSession::new(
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
) -> StoredSession {
    StoredSession {
        origin,
        ..session_record(updated_at)
    }
}

mod children_and_validation;
mod file_safety;
mod legacy_records;
mod old_format;
mod origins;
mod record_contents;
mod record_lookup;
