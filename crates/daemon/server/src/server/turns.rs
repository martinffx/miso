//! `turns`: part of the open root's Session, or of one of its Subagents', from what the root's
//! loop read. A reply about a Session the Client follows is placed in the follow, after every
//! update it holds and before any later one.

use super::follow::Follow;
use super::read::take_snapshot;
use miso_agent::Read;
use miso_client::{
    RpcError, ServerError, ServerMessage, ServerResult, TurnRange, TurnsParams, TurnsReply,
    progress,
};
use miso_core::protocol::RequestId;
use miso_core::session_log::Seq;
use miso_core::types::Session;
use uuid::Uuid;

/// The answer to request `id` about a Session of root `root`, which is `read`. `None` when
/// `follow` sends it. The last turns of a running Session also start its updates; those of the
/// root are followed from `attach` already.
pub(super) fn answer(
    follow: Option<&mut Follow>,
    root: Uuid,
    id: RequestId,
    TurnsParams { session_id, range }: TurnsParams,
    read: Read,
) -> Result<Option<ServerResult>, RpcError> {
    let last = matches!(range, TurnRange::Last { .. });
    match (follow, read) {
        (Some(follow), read) if last && session_id != root => {
            let (seq, session) = follow.start(session_id, read)?;
            result(seq, &session, range).map(Some)
        }
        (follow, Read::Followed(followed)) => {
            let mut attachment = followed.attachment();
            let (seq, session) = take_snapshot(&mut attachment)?;
            let result = result(seq, &session, range)?;
            let Some(follow) = follow else {
                return Ok(Some(result));
            };
            let reply = ServerMessage::ok(id, result);
            let progress = progress(&session, seq);
            follow.after(session_id, attachment.position, reply, progress);
            Ok(None)
        }
        (follow, Read::Stored { seq, session, live }) => {
            let mut session = (*session).clone();
            *session.live_mut() = *live;
            let result = result(seq, &session, range)?;
            let Some(follow) = follow else {
                return Ok(Some(result));
            };
            // The Subagent has ended: after all its feed still has to send.
            let reply = ServerMessage::ok(id, result);
            follow.after(session_id, u64::MAX, reply, Vec::new());
            Ok(None)
        }
    }
}

fn result(seq: Seq, session: &Session, range: TurnRange) -> Result<ServerResult, RpcError> {
    TurnsReply::of(seq, session, range)
        .map(|reply| ServerResult::Turns(Box::new(reply)))
        .ok_or_else(|| {
            RpcError::Server(ServerError::NotFound {
                message: "the Session has no such turn".into(),
            })
        })
}
