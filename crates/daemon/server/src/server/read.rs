//! Reads the Server makes to start or catch up a Client. Each is asked of the root's loop, which
//! owns the Sessions: the Server reads no Session Log.

use tokio::sync::mpsc::{self, UnboundedSender};
use uuid::Uuid;

use miso_agent::{Command, Read, ReadError};
use miso_client::{RpcError, ServerError};
use miso_core::session_log::{LogLine, Seq};
use miso_core::types::Session;
use miso_session::{Attachment, Start};

/// Takes the start out of `attachment`, leaving it to stream only. The start is read once, to
/// answer the Client, so it is moved out rather than cloned.
pub(super) fn take_start(attachment: &mut Attachment) -> Start {
    std::mem::replace(&mut attachment.start, Start::Events(Vec::new()))
}

/// The snapshot `attachment` started on, which every read of the loop's starts on.
pub(super) fn take_snapshot(attachment: &mut Attachment) -> Result<(Seq, Box<Session>), RpcError> {
    match take_start(attachment) {
        Start::Snapshot { seq, session } => Ok((seq, session)),
        Start::Events(_) => {
            tracing::error!("a read of the loop's did not start on a snapshot");
            Err(RpcError::Server(ServerError::Io {
                message: "the Session store failed".into(),
            }))
        }
    }
}

/// Session `session_id` of the root whose loop reads `commands`.
pub(super) async fn ask(
    commands: &UnboundedSender<Command>,
    session_id: Uuid,
) -> Result<Read, RpcError> {
    let (reply, mut answer) = mpsc::unbounded_channel();
    let sent = commands.send(Command::Read { session_id, reply });
    answered(sent.is_ok(), answer.recv().await)
}

/// Every line the log of the root's finished Subagent `child` holds, in order.
pub(super) async fn lines(
    commands: &UnboundedSender<Command>,
    child: Uuid,
) -> Result<Vec<LogLine>, RpcError> {
    let (reply, mut answer) = mpsc::unbounded_channel();
    let sent = commands.send(Command::Lines {
        session_id: child,
        reply,
    });
    answered(sent.is_ok(), answer.recv().await)
}

/// A request the loop did not take, or dropped unanswered, found no live root.
fn answered<T>(sent: bool, answer: Option<Result<T, ReadError>>) -> Result<T, RpcError> {
    let error = match answer.filter(|_| sent) {
        Some(Ok(read)) => return Ok(read),
        Some(Err(ReadError::NotFound(message))) => ServerError::NotFound { message },
        Some(Err(ReadError::Corrupt(message))) => ServerError::Corrupt { message },
        Some(Err(ReadError::Io(message))) => ServerError::Io { message },
        None => ServerError::NotLive,
    };
    Err(RpcError::Server(error))
}
