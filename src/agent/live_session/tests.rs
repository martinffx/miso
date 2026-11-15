use super::*;
use crate::agent::types::{
    AssistantTurn, Item, RestoredUserTurn, ToolItem, ToolItemOrigin, ToolItemStatus, Turn,
    TurnStatus, UserMessage, UserTurnStatus,
};
use crate::project::Project;
use crate::project::test_git::repo_with_worktree;
use crate::session_store::downgrade_to_v4;
use chrono::Duration;
use std::path::Path;
use std::sync::Arc;

mod support;
use support::*;

fn submitting_with_pending_session(submitting_text: &str, pending_text: &str) -> Session {
    let mut session = Session::default();
    let submitting = session
        .create_pending_user_turn(UserMessage::new(submitting_text))
        .unwrap();
    let _ = session.mark_user_turn_ready(submitting);
    let _ = session.select_ready_user_turns();
    let pending = session
        .create_pending_user_turn(UserMessage::new(pending_text))
        .unwrap();
    assert_ne!(submitting, pending);
    session
}

mod child_recovery;
mod continue_and_resume;
mod publishing;
mod record_integrity;
mod resume_interruption;
mod saver_writes;
mod session_model;
mod session_origin;
