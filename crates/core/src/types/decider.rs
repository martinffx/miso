//! A decider's result and how a caller folds it into a Session.
//!
//! A decider reads a Session and returns what it decided: a value for the caller, the Session
//! Events that make the change durable, and the accumulation the Session is left with when
//! `update` alone would not leave it so. Accumulation is in-memory only, so it is never an event;
//! the caller sets it beside the fold.

use super::event::{ApplyError, SessionDraft, SessionEvent};
use super::{Accumulation, Session};
#[cfg(any(test, feature = "test-support"))]
use super::{AssistantTurnUpdateError, CallSettings, event::LiveDelta};

/// What a decider decided.
#[derive(Debug)]
#[must_use = "a decider only decides: fold its events into a Session"]
pub struct Decided<T> {
    pub(super) value: T,
    pub(super) events: Vec<SessionEvent>,
    /// `None` leaves whatever folding the events produced.
    pub(super) accumulation: Option<Accumulation>,
}

impl<T> Decided<T> {
    /// Test support: the events this decision appends.
    #[cfg(any(test, feature = "test-support"))]
    pub fn events(&self) -> &[SessionEvent] {
        &self.events
    }

    /// `value` and the `events` that bring it about, leaving the accumulation as folding sets it.
    pub(super) fn new(value: T, events: Vec<SessionEvent>) -> Self {
        Self {
            value,
            events,
            accumulation: None,
        }
    }
}

impl SessionDraft {
    /// Applies one decider's events and accumulation to the draft. A decider's refusal is its
    /// error, with nothing changed; its events not applying is a bug, so that panics.
    pub fn apply_decider<T, E>(
        &mut self,
        decider: impl FnOnce(&Session) -> Result<Decided<T>, E>,
    ) -> Result<T, E> {
        let Decided {
            value,
            events,
            accumulation,
        } = decider(self.session())?;
        self.apply(events)
            .expect("a decider's events apply to the Session it decided against");
        if let Some(accumulation) = accumulation {
            *self.accumulation_mut() = accumulation;
        }
        Ok(value)
    }

    /// `apply_decider` for a decider that cannot refuse. A decider whose events do not apply is
    /// a bug, so that panics.
    pub fn apply_certain_decider<T>(&mut self, decider: impl FnOnce(&Session) -> Decided<T>) -> T {
        self.apply_decider(|session| Ok::<_, ApplyError>(decider(session)))
            .expect("a decider's events apply to the Session it decided against")
    }
}

/// Runs `decider` against `session` and folds the result in: decide, then
/// `update`. A refused decision leaves `session` untouched.
pub fn apply_decider<T, E>(
    session: &mut Session,
    decider: impl FnOnce(&Session) -> Result<Decided<T>, E>,
) -> Result<T, E> {
    let mut draft = SessionDraft::new(session.clone());
    let value = draft.apply_decider(decider)?;
    *session = draft.into_parts().0;
    Ok(value)
}

/// Test support: `apply_decider` for a decider that cannot refuse. A decider whose events do not
/// apply is a bug, so that panics.
#[cfg(any(test, feature = "test-support"))]
pub fn apply_certain_decider<T>(
    session: &mut Session,
    decider: impl FnOnce(&Session) -> Decided<T>,
) -> T {
    apply_decider(session, |session| Ok::<_, ApplyError>(decider(session)))
        .expect("a decider's events apply to the Session it decided against")
}

/// Test support: replaces the Session's runtime settings and records their model as the stored one.
#[cfg(any(test, feature = "test-support"))]
pub fn apply_settings(session: &mut Session, settings: CallSettings) {
    let mut draft = SessionDraft::new(session.clone());
    draft.replace_settings(settings);
    *session = draft.into_parts().0;
}

/// Sets the runtime model and records it as the stored one.
#[cfg(any(test, feature = "test-support"))]
pub fn apply_model(session: &mut Session, model: crate::config::ModelId) {
    let mut draft = SessionDraft::new(session.clone());
    draft.set_model(model);
    *session = draft.into_parts().0;
}

/// Sets the reasoning effort, a runtime setting.
#[cfg(test)]
pub(crate) fn apply_reasoning_effort(session: &mut Session, effort: Option<super::Effort>) {
    let mut draft = SessionDraft::new(session.clone());
    draft.set_reasoning_effort(effort);
    *session = draft.into_parts().0;
}

/// Streams the delta `decide` builds from `session` into it; `None` is a no-op that leaves the
/// Session (and its `Arc`s) untouched.
#[cfg(any(test, feature = "test-support"))]
fn apply_delta(
    session: &mut Session,
    decide: impl FnOnce(&Session) -> Option<LiveDelta>,
) -> Result<(), AssistantTurnUpdateError> {
    if let Some(delta) = decide(session) {
        *session = session
            .stream(&delta)
            .expect("a decider's delta applies to the Session it decided against");
    }
    Ok(())
}

/// Test support: starts a Streaming assistant turn: decide the delta, then stream it.
#[cfg(any(test, feature = "test-support"))]
pub fn apply_start_assistant_turn(session: &mut Session) -> Result<(), AssistantTurnUpdateError> {
    let delta = session.start_assistant_turn()?;
    *session = session
        .stream(&delta)
        .expect("a decider's delta applies to the Session it decided against");
    Ok(())
}

/// Test support: streams response text into the Streaming turn.
#[cfg(any(test, feature = "test-support"))]
pub fn apply_response_text(
    session: &mut Session,
    text: &str,
) -> Result<(), AssistantTurnUpdateError> {
    apply_delta(session, |s| s.response_text_delta(text))
}

/// Streams a reasoning summary into the Streaming turn.
#[cfg(any(test, feature = "test-support"))]
pub fn apply_reasoning_summary(
    session: &mut Session,
    provider_id: Option<String>,
    text: &str,
) -> Result<(), AssistantTurnUpdateError> {
    apply_delta(session, |s| s.reasoning_summary_delta(provider_id, text))
}

/// Opens an empty Running reasoning item in the Streaming turn.
#[cfg(test)]
pub(crate) fn apply_start_reasoning(
    session: &mut Session,
    provider_id: Option<String>,
) -> Result<(), AssistantTurnUpdateError> {
    apply_delta(session, |s| s.start_reasoning_delta(provider_id))
}

/// Completes a reasoning item of the Streaming turn.
#[cfg(any(test, feature = "test-support"))]
pub fn apply_complete_reasoning(
    session: &mut Session,
    provider_id: Option<String>,
    summaries: Vec<String>,
    content: Vec<String>,
    encrypted_content: Option<String>,
) -> Result<(), AssistantTurnUpdateError> {
    apply_delta(session, |s| {
        s.complete_reasoning_delta(provider_id, summaries, content, encrypted_content)
    })
}
