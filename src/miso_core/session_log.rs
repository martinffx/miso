//! What a Session Log and a followed Live Session are made of. Reading and writing logs stays in
//! `session_store`.

use crate::agent::protocol::RequestId;
use crate::agent::types::event::{DraftUpdate, LiveDelta, SessionEvent};
use crate::agent::types::{LiveChange, Session, SessionKind};
use crate::config::ModelId;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use uuid::Uuid;

/// A position in a log: 1 for the first line, then one more for each line.
pub(crate) type Seq = u64;

// review-decision: the Session Log carries no format marker — no older log format exists and a later one can add a marker read as v1 when absent (ADR-0006). Yolo mode added a SessionField variant, and Lasting Subagents added SessionField::AssignmentOpened and Turn::DelegatedMessage: a pre-change binary cannot read a log containing either (accepted downgrade cost, ADR-0017). Reconsider before the next breaking change to SessionEvent or LogLine, or when Miso leaves alpha.
/// One line of a log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct LogLine {
    pub(crate) seq: Seq,
    pub(crate) at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) request_id: Option<RequestId>,
    pub(crate) event: SessionEvent,
    /// Marks the last line of a committed batch; a commit without it never finished.
    #[serde(default, skip_serializing_if = "is_false")]
    pub(crate) end: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// A root Session as a listing shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedSession {
    pub id: Uuid,
    pub launch_directory: PathBuf,
    /// The raw text of the first User Turn.
    pub title: Option<String>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

/// What a followed Live Session sends.
#[derive(Debug, Clone)]
pub(crate) enum SessionUpdate {
    /// One written batch, numbered, in seq order. It may be only part of a commit, split around draft
    /// deltas at decider boundaries; only the last chunk carries `end`.
    Committed(Vec<LogLine>),
    /// A streaming change, applied after the line `after_seq`. Never logged.
    Delta { after_seq: Seq, delta: LiveDelta },
    /// A change to the Session's live state, applied after the line `after_seq`. Never logged.
    Live { after_seq: Seq, change: LiveChange },
}

impl SessionUpdate {
    pub(crate) fn from_draft(after_seq: Seq, update: DraftUpdate) -> Self {
        match update {
            DraftUpdate::Delta(delta) => Self::Delta { after_seq, delta },
            DraftUpdate::Live(change) => Self::Live { after_seq, change },
        }
    }
}

/// The Model ID a root Session was last saved with; `None` for a new Session or a record saved
/// before Model IDs were stored.
pub fn stored_model(session: &Session) -> Option<&ModelId> {
    match session.kind() {
        SessionKind::Root { model, .. } => model.as_ref(),
        SessionKind::Delegated(_) => None,
    }
}

/// What the one live error of a failed log write says. A Client that follows the Session tells it
/// by this text: a Session that is no longer being saved sends it no more lines.
pub(crate) const LOG_WRITE_FAILED: &str =
    "The session log could not be written; this Session is no longer being saved.";
