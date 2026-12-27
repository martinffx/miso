//! Keep the original attachment through verification and destination acceptance.
//! The Agent sends the verified instruction only to the winning request.
use super::{Attached, Command, Reply, ReplySender, RequestId, Uuid};

pub(super) async fn build(attached: &mut Attached, id: RequestId, review_id: Uuid) -> Reply {
    let (destination, mut approved) = tokio::sync::mpsc::channel(1);
    let (reply, settled) = ReplySender::channel();
    let command = Command::BuildFresh {
        request_id: id,
        session_id: attached.session_id(),
        review_id,
        reply,
        destination,
    };
    let failed = || Reply::Failed {
        message: "The planning Session ended during handoff".into(),
    };
    if attached.send(command).is_err() {
        return failed();
    }
    let Some((instruction, confirm)) = approved.recv().await else {
        return settled.await.unwrap_or_else(|_| failed());
    };
    let fresh = match attached.fresh().await {
        Ok(fresh) => fresh,
        Err(error) => {
            confirm.send(Reply::Failed {
                message: error.to_string(),
            });
            return settled.await.unwrap_or_else(|_| failed());
        }
    };
    // A dropped StartPlan drops its reply, waking the original Agent to fail the request.
    let _ = fresh.send(Command::StartPlan {
        instruction,
        reply: confirm,
    });
    let reply = settled.await.unwrap_or_else(|_| failed());
    if let Reply::Accepted { .. } = reply {
        attached.move_to(fresh);
        return super::moved(attached);
    }
    reply
}
