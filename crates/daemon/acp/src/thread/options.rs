//! The editor's changes of the model, mode, Yolo Mode and Auto Approval, and which providers are
//! signed in, which decides the models it is offered.

use agent_client_protocol::v1::Responder;
use agent_client_protocol::v1::schema::SetSessionConfigOptionResponse;
use uuid::Uuid;

use super::{Owner, STOPPED_HINT, Stop};
use crate::error::internal;
use miso_core::protocol::{Action, Outcome, Reply, RequestId};

/// The text with which a Client asks which providers are signed in.
const CONFIG: &str = "/config";

/// Whether the providers' credentials were read, which decides the models the editor can pick.
pub(super) enum Read {
    /// Not read yet: only the active provider's models are listed.
    Wanted,
    /// Asked by this request.
    Asked(RequestId),
    /// Read, or given up on.
    Done,
}

impl Owner {
    /// Asks which providers are signed in, once, while the Session shows no error or preparation
    /// failure: a submission clears them for every Client, and an error not shown is one that no
    /// one reads. The Agent answers it mid-turn and changes nothing else.
    pub(super) fn read_providers(&mut self) {
        // Nothing is asked before the call that opened the thread is answered.
        if self.answering.is_some() {
            return;
        }
        let live = self.follow.replicas().root().live();
        if !matches!(self.providers, Read::Wanted)
            || live.error().is_some()
            || !live.preparation_failures().is_empty()
        {
            return;
        }
        let id = RequestId::new_v4();
        let action = Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: CONFIG.to_owned(),
        };
        self.providers = if self.send(id, action) {
            Read::Asked(id)
        } else {
            Read::Done
        };
    }

    /// The read of the providers in flight is lost with the Daemon that was asked: it is asked
    /// again on the next connection, when the Session shows no error. A read that was answered,
    /// or given up on, stays so.
    pub(super) fn read_providers_again(&mut self) {
        if matches!(self.providers, Read::Asked(_)) {
            self.providers = Read::Wanted;
        }
    }

    /// `session/set_config_option`: sends `action`, and answers `responder` with the reply to it.
    /// A stopped thread has no Daemon to change anything on: the editor's next prompt connects
    /// again, and the value it reads from the Session then is the one that applies.
    pub(super) fn change(
        &mut self,
        action: Action,
        responder: Responder<SetSessionConfigOptionResponse>,
    ) {
        if self.is_stopped() {
            let _ = responder.respond_with_error(internal(STOPPED_HINT));
            return;
        }
        let id = RequestId::new_v4();
        if self.send(id, action) {
            self.changes.insert(id, responder);
        } else {
            let _ = responder.respond_with_error(internal("lost the connection to the daemon"));
        }
    }

    /// Takes the reply to request `id` when it is a change of an option or the read of the
    /// providers; whether it was. An accepted change is answered with the options as the Session
    /// shows them, and a refused one with why, leaving the options as they were.
    pub(super) fn settled(&mut self, id: RequestId, reply: &Reply) -> Result<bool, Stop> {
        if let Some(responder) = self.changes.remove(&id) {
            let answered = match reply {
                Reply::Accepted { .. } => {
                    let options = self.sent.options(self.follow.replicas().root());
                    responder.respond(SetSessionConfigOptionResponse::new(options))
                }
                Reply::Rejected { reason } => {
                    responder.respond_with_error(internal(&reason.to_string()))
                }
                Reply::Failed { message } => responder.respond_with_error(internal(message)),
            };
            return answered.map(|()| true).map_err(|_| Stop::Quiet);
        }
        if !matches!(self.providers, Read::Asked(asked) if asked == id) {
            return Ok(false);
        }
        self.providers = Read::Done;
        match reply {
            Reply::Accepted {
                outcome: Some(Outcome::Config(statuses)),
                ..
            } => self.sent.signed_in(statuses.clone()),
            other => tracing::warn!(?other, "could not read the providers"),
        }
        Ok(true)
    }

    /// The Daemon refused request `id`, or answered it with something that is no message: whichever
    /// of ours it was, it is over.
    pub(super) fn refused(&mut self, id: RequestId, message: String) {
        if let Some(responder) = self.changes.remove(&id) {
            let _ = responder.respond_with_error(internal(&message));
        } else if matches!(self.providers, Read::Asked(asked) if asked == id) {
            tracing::warn!(%message, "could not read the providers");
            self.providers = Read::Done;
        } else {
            self.follow.prompts().refused(id, message);
        }
    }
}
