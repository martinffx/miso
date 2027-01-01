//! A Subagent's Live Session: starting one, and recovering the children a root left unfinished
//! when it resumes.

use super::requests::Known;
use super::{LiveSession, LiveSessionError, amend_log, close_log, created_event, lock};
use crate::session_store::log::{LogError, RequestId, SessionLog};
use crate::session_store::{SessionStore, SessionStoreError};
use miso_core::protocol::Reply;
use miso_core::types::event::{SessionDraft, SessionEvent};
use miso_core::types::{
    Continuation, DelegatedMessageStatus, RunOutcome, Session, SessionKind, Turn,
};
use std::collections::HashMap;
use tokio::sync::watch;
use uuid::Uuid;

/// The Subagents recovery left on an open Assignment, for the root's loop to start again. It is
/// not `Clone`, so whoever takes it owns the only copy.
#[derive(Debug, Default)]
#[must_use = "these Subagents still have to be started again"]
pub struct OpenSubagents(pub(super) Vec<Session>);

impl IntoIterator for OpenSubagents {
    type Item = Session;
    type IntoIter = std::vec::IntoIter<Session>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

/// What recovering a root's children leaves to be done.
pub(super) struct ChildRecovery {
    /// Per child recovered here, the events for that child's own log, which the caller writes
    /// before the draft's import events.
    pub(super) settlements: Vec<(Uuid, Vec<SessionEvent>)>,
    pub(super) open: OpenSubagents,
}

impl LiveSession {
    /// Starts a child's Live Session and writes its `Created` log, waiting until it is on disk,
    /// before returning: the parent gets its receipt only after.
    pub fn start_child(store: SessionStore, session: Session) -> Result<Self, LiveSessionError> {
        let SessionKind::Delegated(metadata) = session.kind() else {
            return Err(SessionStoreError::Validation(
                "only a delegated Session starts as a child".into(),
            )
            .into());
        };
        let path = store.child_log_path(metadata.delegating_session_id, session.id());
        let (write_failure, _receiver) = watch::channel(None);
        let (mut log, existing) = SessionLog::open_writer_with_failure(
            &path,
            session.id(),
            store.origin(),
            write_failure.clone(),
            1,
        )?;
        if existing.is_some() {
            // A child's log is made here once; a second `Created` would corrupt it.
            return Err(LogError::Exists(path).into());
        }
        let first = created_event(&store, &session);
        let written = log.append(None, vec![first]).and_then(|_| log.flush());
        if let Err(error) = written {
            // A log left behind would be imported by a later resume as a child that never started.
            if let Err(delete_error) = log.delete() {
                tracing::warn!(%delete_error, "could not remove the log of a child that failed to start");
            }
            return Err(error.into());
        }
        Ok(Self::with_log_and_failure(
            store,
            Some(log),
            session,
            write_failure,
        ))
    }

    /// Reopens the Live Session of Subagent `child_id` from its stored log: takes the log's lock
    /// and restores its request replies, so a retry of an earlier request is answered once more.
    /// Opens no Assignment and runs no loop. A missing log, one another process holds and one that
    /// is not a child of root `delegating_session_id` are errors.
    pub fn reopen_child(
        store: SessionStore,
        delegating_session_id: Uuid,
        child_id: Uuid,
    ) -> Result<Self, LiveSessionError> {
        let path = store.child_log_path(delegating_session_id, child_id);
        let (write_failure, _receiver) = watch::channel(None);
        let (mut log, session) = SessionLog::open_writer_with_failure(
            &path,
            child_id,
            store.origin(),
            write_failure.clone(),
            1,
        )?;
        let Some(session) = session else {
            // Opening made the file: with nothing in it, it goes again.
            close_log(log);
            return Err(store.not_found(child_id).into());
        };
        if session
            .delegation()
            .is_none_or(|metadata| metadata.delegating_session_id != delegating_session_id)
        {
            return Err(SessionStoreError::Validation(format!(
                "Session {child_id} is not a child of this root"
            ))
            .into());
        }
        let requests = log.take_requests();
        let live = Self::with_log_and_failure(store, Some(log), session, write_failure);
        *lock(&live.requests) = requests
            .into_iter()
            .map(|(id, reply)| (id, Known::Settled(reply)))
            .collect();
        Ok(live)
    }
}

/// Recovers each unsettled child of the root `draft`, leaving its Assignment open unless it cannot
/// be continued, lists each child it replayed in the draft's live state (a settled one whose
/// result the root holds is not replayed, and so not listed), imports each settled result and
/// settles each Delegated Message still sending. A root that may answer an imported result selects
/// it for its next call.
pub(super) fn recover_children_in(
    store: &SessionStore,
    draft: &mut SessionDraft,
) -> Result<ChildRecovery, LiveSessionError> {
    let mut records = store.children_to_recover(draft.session())?;
    let mut settlements = Vec::new();
    for record in &mut records {
        if record
            .session
            .delegation()
            .is_some_and(|metadata| !metadata.is_settled())
        {
            let mut child = SessionDraft::new(record.session.clone());
            // The root's stop is the Subagent's too, so what it had taken is not sent again.
            if draft.session().continuation() == Continuation::Stopped {
                child.apply_certain_decider(Session::record_stop);
            }
            // Unlike a root's, a message still loading stays, and its next loop loads and sends it:
            // a Subagent has no Composer to give the text back to.
            child.apply_certain_decider(Session::recover_cut_off_work);
            if let Some(outcome) = child.session().recovered_outcome(draft.session()) {
                child.apply_certain_decider(|s| s.end_assignment(outcome));
            }
            let (recovered, events, _) = child.into_parts();
            if !events.is_empty() {
                settlements.push((recovered.id(), events));
            }
            record.session = recovered;
        }
    }
    let mut answer = false;
    for record in &records {
        draft.live_mut().put_child(record.session.clone());
        let imported = draft.apply_certain_decider(|s| s.import_child_result(&record.session));
        answer |= imported
            && record
                .session
                .delegation()
                .and_then(|metadata| metadata.outcome())
                .is_some_and(RunOutcome::delivers_without_prompt);
    }
    // An open turn takes the result itself. Without a logged Mode there is none to answer in.
    let root = draft.session();
    if answer
        && !root.continuation().holds()
        && !root.has_active_assistant_turn()
        && root.logged_mode().is_some()
    {
        draft.apply_certain_decider(Session::select_child_results);
    }
    settle_sending_messages(store, draft);
    let open = records
        .into_iter()
        .map(|record| record.session)
        .filter(|child| child.delegation().is_some_and(|run| !run.is_settled()))
        .collect();
    Ok(ChildRecovery {
        settlements,
        open: OpenSubagents(open),
    })
}

/// Settles each Delegated Message of the root `draft` that a crash left sending: delivered if its
/// Subagent's own log holds an `Accepted` reply for its Request ID, and otherwise not delivered
/// (a refusal, no line, or a log that is missing or cannot be read). Nothing is resent. A
/// Subagent's log is read only if a message to it is still sending.
fn settle_sending_messages(store: &SessionStore, draft: &mut SessionDraft) {
    let root_id = draft.session().id();
    let sending: Vec<(RequestId, Uuid)> = draft
        .session()
        .turns()
        .iter()
        .filter_map(|turn| match &**turn {
            Turn::DelegatedMessage(message) if !message.is_settled() => {
                Some((message.id(), message.subagent()))
            }
            _ => None,
        })
        .collect();
    let mut replies: HashMap<Uuid, HashMap<RequestId, Reply>> = HashMap::new();
    for (id, child_id) in sending {
        let answered = replies.entry(child_id).or_insert_with(|| {
            store
                .child_request_replies(root_id, child_id)
                .unwrap_or_else(|error| {
                    tracing::warn!(%child_id, %error, "a Subagent's log could not be read");
                    HashMap::new()
                })
        });
        let delivery = match answered.get(&id) {
            Some(Reply::Accepted { .. }) => DelegatedMessageStatus::Delivered,
            _ => DelegatedMessageStatus::NotDelivered {
                reason: "Miso stopped before it was delivered".into(),
            },
        };
        draft.apply_certain_decider(|s| s.settle_delegated_message(id, delivery));
    }
}

/// Appends each recovered child's events to that child's own log, one at a time, and syncs them.
pub(super) fn write_child_settlements(
    store: &SessionStore,
    root_id: Uuid,
    settled: Vec<(Uuid, Vec<SessionEvent>)>,
) -> Result<(), LiveSessionError> {
    for (child_id, events) in settled {
        amend_log(
            store,
            store.child_log_path(root_id, child_id),
            child_id,
            |_| Ok(events),
        )?;
    }
    Ok(())
}
