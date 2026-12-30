//! Keep the original attachment through verification and destination acceptance.
//! The Agent sends the verified instruction only to the winning request.
use super::{Attached, Command, Reply, ReplySender, RequestId, Uuid};

pub(super) async fn build(
    attached: &mut Attached,
    id: RequestId,
    review_id: Uuid,
    note: Option<miso_core::types::ApprovalNote>,
) -> Reply {
    let (destination, mut approved) = tokio::sync::mpsc::channel(1);
    let (reply, settled) = ReplySender::channel();
    let command = Command::BuildFresh {
        request_id: id,
        session_id: attached.session_id(),
        review_id,
        reply,
        destination,
        note,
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
        Ok(fresh) if fresh.store().origin() == attached.store().origin() => fresh,
        Ok(_) => {
            confirm.send(Reply::Failed {
                message: "The workspace changed during plan approval.".into(),
            });
            return settled.await.unwrap_or_else(|_| failed());
        }
        Err(error) => {
            confirm.send(Reply::Failed {
                message: error.to_string(),
            });
            return settled.await.unwrap_or_else(|_| failed());
        }
    };
    // A dropped StartPlan drops its reply, waking the original Agent to fail the request.
    let (reply, result) = ReplySender::channel();
    let _ = fresh.send(Command::StartPlan { instruction, reply });
    // Destination acceptance commits the move. A later source log failure
    // remains visible on the planning Session and must not invite a second build.
    let outcome = result.await.unwrap_or_else(|_| failed());
    let accepted = matches!(outcome, Reply::Accepted { .. });
    confirm.send(outcome);
    let reply = settled.await.unwrap_or_else(|_| failed());
    if accepted {
        attached.move_to(fresh);
        return super::moved(attached);
    }
    reply
}
