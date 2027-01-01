//! The `update` call and the `update/status` notification.

use miso_client::{
    RpcError, SelfUpdateParams, SelfUpdateStatus, ServerError, ServerMessage, ServerResult,
};
use miso_core::protocol::RequestId;
use tokio::sync::watch;

use super::{Serving, Stage, hello_first};
use crate::update::{SelfUpdateError, SelfUpdateState};

impl Serving<'_> {
    /// Answers `update`. A check waits on the network, so its answer is owed like a request's
    /// reply.
    pub(super) fn self_update(
        &mut self,
        id: RequestId,
        params: SelfUpdateParams,
    ) -> Option<ServerMessage> {
        if matches!(self.stage, Stage::Fresh) {
            return Some(ServerMessage::error(Some(id), hello_first()));
        }
        let Some(self_update) = self.self_update else {
            return Some(refused(id, "this miso does not update itself".into()));
        };
        let done = match params {
            SelfUpdateParams::Check => {
                let self_update = self_update.clone();
                self.pending.push(Box::pin(
                    async move { answer(id, self_update.check().await) },
                ));
                return None;
            }
            SelfUpdateParams::Install => self_update.install(),
            SelfUpdateParams::Skip { version } => self_update.skip(version),
        };
        let state = done.map(|()| self_update.subscribe().borrow().clone());
        Some(answer(id, state))
    }

    /// Starts telling the Client of the Self-Update, beginning with where it stands now.
    pub(super) fn follow_status(&mut self) {
        if self.status.is_none() {
            self.status = self.self_update.map(|self_update| {
                let mut status = self_update.subscribe();
                status.mark_changed();
                status
            });
        }
    }
}

/// The next status to send, or `None` when there is nothing to follow.
pub(super) async fn next_status(
    status: &mut Option<watch::Receiver<SelfUpdateState>>,
) -> Option<ServerMessage> {
    let status = status.as_mut()?;
    status.changed().await.ok()?;
    let state = status.borrow_and_update().clone();
    Some(ServerMessage::SelfUpdateStatus(state.into()))
}

fn answer(id: RequestId, state: Result<SelfUpdateState, SelfUpdateError>) -> ServerMessage {
    match state {
        Ok(state) => ServerMessage::ok(id, ServerResult::SelfUpdate(state.into())),
        Err(error) => refused(id, error.to_string()),
    }
}

fn refused(id: RequestId, message: String) -> ServerMessage {
    ServerMessage::error(Some(id), RpcError::Server(ServerError::Io { message }))
}

impl From<SelfUpdateState> for SelfUpdateStatus {
    fn from(state: SelfUpdateState) -> Self {
        match state {
            SelfUpdateState::Current => Self::Current,
            SelfUpdateState::Available(version) => Self::Available { version },
            SelfUpdateState::Installing(version) => Self::Installing { version },
            SelfUpdateState::Installed(version) => Self::Installed { version },
            SelfUpdateState::Failed(version, reason) => Self::Failed { version, reason },
        }
    }
}
