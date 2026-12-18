//! A Subagent's Live Session: starting one, and settling the children a root left unfinished when
//! it resumes.

use super::requests::Known;
use super::{LiveSession, LiveSessionError, amend_log, close_log, created_event, lock};
use crate::agent::protocol::Reply;
use crate::agent::types::event::{SessionDraft, SessionEvent};
use crate::agent::types::{DelegatedMessageStatus, RunOutcome, Session, SessionKind, Turn};
use crate::session_store::log::{LogError, RequestId, SessionLog};
use crate::session_store::{SessionStore, SessionStoreError};
use std::collections::HashMap;
use tokio::sync::watch;
use uuid::Uuid;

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
    pub(crate) fn reopen_child(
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

/// Settles each unsettled child of the root `draft` (Interrupted, its open turns settled first),
/// lists every child in the draft's live state, imports its result and settles each Delegated
/// Message still sending. Returns, per child settled here, the events for that child's own log,
/// which the caller writes before the draft's import events.
pub(super) fn recover_children_in(
    store: &SessionStore,
    draft: &mut SessionDraft,
) -> Result<Vec<(Uuid, Vec<SessionEvent>)>, LiveSessionError> {
    let mut records = store.children(draft.session().id())?;
    let mut settled = Vec::new();
    for record in &mut records {
        if record
            .session
            .delegation()
            .is_some_and(|metadata| !metadata.is_settled())
        {
            let mut child = SessionDraft::new(record.session.clone());
            // The root's own steps, in its order: a User Turn a crash left half sent or half
            // prepared would keep every later Assignment from settling.
            child.apply_certain_decider(|s| s.recover_submitting_user_turns());
            child.apply_certain_decider(|s| s.recover_open_tool_response_turns());
            // A command that was running is Failed and its turn Recorded, so the next message
            // carries its output and nothing runs it again.
            child.apply_certain_decider(|s| s.recover_running_user_shell_calls());
            child.apply_certain_decider(|s| s.recover_materializing_user_turns());
            let incomplete_response = child
                .session()
                .assignment_last_assistant_turn()
                .map(|assistant| assistant.response_text())
                .unwrap_or_default();
            child
                .apply_decider(|s| {
                    s.settle_delegation(RunOutcome::Interrupted {
                        incomplete_response,
                    })
                })
                .map_err(|error| SessionStoreError::Validation(error.to_string()))?;
            let (recovered, events, _) = child.into_parts();
            settled.push((recovered.id(), events));
            record.session = recovered;
        }
    }
    for record in &records {
        draft.live_mut().put_child(record.session.clone());
        draft.apply_certain_decider(|s| s.import_child_result(&record.session));
    }
    settle_sending_messages(store, draft);
    Ok(settled)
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

/// Appends each settled child's events to that child's own log, one at a time, and syncs them.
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
