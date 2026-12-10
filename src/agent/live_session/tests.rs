use super::*;
use crate::agent::live_session::attach::{Attachment, SessionUpdate, Start};
use crate::agent::replica::Replica;
use crate::agent::types::apply_certain_decider;
use crate::agent::types::{
    AssistantTurn, Item, RestoredUserTurn, ToolItem, ToolItemOrigin, ToolItemStatus, Turn,
    TurnStatus, UserMessage, UserTurnStatus,
};
use crate::agent::types::{apply_decider, apply_response_text, apply_start_assistant_turn};
use crate::project::Project;
use crate::project::test_git::repo_with_worktree;
use crate::session_store::StoredSession;
use crate::session_store::{downgrade_to_v4, seed_record};
use chrono::{DateTime, Duration};
use std::path::Path;
use tokio::sync::broadcast::error::TryRecvError;

fn project() -> Project {
    Project::from_cwd(Path::new("/tmp/projects/miso")).unwrap()
}

fn finalized_session(text: &str) -> Session {
    let mut session = Session::default();
    let turn_id = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new(text))
    })
    .unwrap();
    let _ = apply_decider(&mut session, |s| s.mark_user_turn_ready(turn_id));
    let turn_ids = apply_certain_decider(&mut session, |s| s.select_ready_user_turns());
    let _ = apply_decider(&mut session, |s| {
        s.mark_submitting_user_turns_done(&turn_ids)
    });
    apply_start_assistant_turn(&mut session).unwrap();
    apply_response_text(&mut session, "done").unwrap();
    apply_decider(&mut session, |s| s.finalize_assistant_turn()).unwrap();
    session
}

fn awaiting_tool_response_session() -> (Session, crate::agent::types::ItemId) {
    let mut session = finalized_session("first");
    let tool_id = Uuid::new_v4();
    session
        .turns_mut_for_test()
        .push(Turn::Assistant(AssistantTurn::for_test(
            TurnStatus::AwaitingToolResponse,
            Utc::now(),
            vec![Item::Tool(
                ToolItem::fixture("approval", "Need approval?", ToolItemStatus::Pending, None)
                    .with_id(tool_id),
            )],
        )));
    (session, tool_id)
}

fn submitting_session(text: &str) -> Session {
    let mut session = Session::default();
    let turn_id = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new(text))
    })
    .unwrap();
    let _ = apply_decider(&mut session, |s| s.mark_user_turn_ready(turn_id));
    let _ = apply_certain_decider(&mut session, |s| s.select_ready_user_turns());
    session
}

fn submitting_with_pending_session(submitting_text: &str, pending_text: &str) -> Session {
    let mut session = Session::default();
    let submitting = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new(submitting_text))
    })
    .unwrap();
    let _ = apply_decider(&mut session, |s| s.mark_user_turn_ready(submitting));
    let _ = apply_certain_decider(&mut session, |s| s.select_ready_user_turns());
    let pending = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new(pending_text))
    })
    .unwrap();
    assert_ne!(submitting, pending);
    session
}

fn record_for(session: Session, updated_at: DateTime<Utc>) -> StoredSession {
    StoredSession::new(
        crate::session_store::test_origin(),
        Some("main".to_string()),
        updated_at - Duration::seconds(5),
        updated_at,
        session,
    )
}

/// Seeds a Session Log through the store, the way a previous run would have left it.
fn seed(store: &SessionStore, session: &Session) {
    seed_record(store, &record_for(session.clone(), Utc::now()));
}

/// The lines of a stored root's log.
fn log_lines(store: &SessionStore, id: Uuid) -> Vec<crate::session_store::log::LogLine> {
    crate::session_store::log::read_log(&store.log_path(id)).unwrap()
}

fn delegated(session: Session, parent: Uuid) -> Session {
    use crate::agent::types::{AssignmentProvenance, DelegatedAssignment, DelegationMetadata};
    Session::delegated_from(
        session,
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

fn config_with_model(model: &str) -> crate::config::Config {
    crate::config::Config {
        model: model.parse().unwrap(),
        ..crate::config::Config::default()
    }
}

fn add_finished_user_turn(draft: &mut SessionDraft, text: &str) {
    let id = draft
        .apply_decider(|s| s.create_pending_user_turn(UserMessage::new(text)))
        .unwrap();
    draft.apply_decider(|s| s.mark_user_turn_ready(id)).unwrap();
    let selected = draft.apply_certain_decider(|s| s.select_ready_user_turns());
    draft
        .apply_decider(|s| s.mark_submitting_user_turns_done(&selected))
        .unwrap();
}

fn record_at(
    origin: &crate::project::SessionOrigin,
    session: Session,
    updated_at: DateTime<Utc>,
) -> StoredSession {
    StoredSession::new(
        origin.clone(),
        None,
        updated_at - Duration::seconds(5),
        updated_at,
        session,
    )
}

fn store_for(state: &Path, origin: &crate::project::SessionOrigin) -> SessionStore {
    let project = Project::from_origin(origin).unwrap();
    SessionStore::new(state.to_path_buf(), project, origin.clone())
}

fn user_turn_status(turn: &Turn) -> Option<UserTurnStatus> {
    turn.as_user().map(|user| user.status())
}

fn user_turn_text(turn: &Turn) -> Option<String> {
    turn.as_user().map(|user| user.text())
}

fn new_live() -> (tempfile::TempDir, LiveSession) {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let (live, _) = LiveSession::start_mode(store, StartupSessionMode::New).unwrap();
    (dir, live)
}

fn progress() -> crate::tool::context::ToolProgress {
    crate::tool::context::ToolProgress {
        text: "working".into(),
        data: None,
    }
}

/// A Replica attached to a Live Session's Feed: what a follower holds of what is published.
struct Follower {
    replica: Replica,
    attached: Attachment,
}

impl Follower {
    async fn attach(live: &LiveSession) -> Self {
        let attached = live.attach(None).await.unwrap();
        let Start::Snapshot { seq, session } = &attached.start else {
            panic!("expected a snapshot");
        };
        Self {
            replica: Replica::new(*seq, (**session).clone()),
            attached,
        }
    }

    /// Folds every update the Feed has sent so far and returns them. The Feed sends as the Live
    /// Session changes, so nothing is waited for.
    fn catch_up(&mut self) -> Vec<SessionUpdate> {
        let mut got = Vec::new();
        loop {
            match self.attached.updates.try_recv() {
                Ok(update) => {
                    self.replica.apply(update.clone()).unwrap();
                    got.push(update);
                }
                Err(TryRecvError::Empty) => break,
                Err(other) => panic!("the Feed's updates ended or lagged: {other:?}"),
            }
        }
        got
    }

    /// The followed Session once every update sent so far is folded in.
    fn session(&mut self) -> &Session {
        self.catch_up();
        self.replica.session()
    }
}

/// Whether a subscriber registered now would be woken by a publish.
fn subscribe(live: &LiveSession) -> watch::Receiver<Session> {
    live.published.subscribe()
}

mod attach;
mod child_recovery;
mod continue_and_resume;
mod log_commits;
mod publishing;
mod record_integrity;
mod request_acks;
mod resume_interruption;
mod session_model;
mod session_origin;
mod startup_recovery;
