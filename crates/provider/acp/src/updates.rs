//! One ordered stream per prompt. Process and Session identity are checked before
//! translating an update. The SDK's response callback closes the stream in wire order.
use agent_client_protocol::v1::schema::{
    ContentBlock, SessionNotification, SessionUpdate, ToolCallContent, ToolCallStatus,
};
use miso_core::acp::Update;
use miso_core::types::{ActivityUpdate, ExternalStatus};
use std::sync::Arc;
use tokio::sync::{Mutex, mpsc};

#[derive(Clone, Default)]
pub(super) struct Updates(pub(super) Arc<Mutex<Option<Prompt>>>);

pub(super) struct Prompt {
    pub(super) session: String,
    pub(super) sender: mpsc::Sender<Update>,
    pub(super) permissions:
        std::collections::HashMap<miso_core::types::ItemId, super::permission::Pending>,
}

impl Updates {
    pub(super) async fn begin(&self, session: String, sender: mpsc::Sender<Update>) {
        *self.0.lock().await = Some(Prompt {
            session,
            sender,
            permissions: Default::default(),
        });
    }

    pub(super) async fn finish(&self) {
        self.0.lock().await.take();
    }

    pub(super) async fn receive(&self, notification: SessionNotification) {
        let prompt = self.0.lock().await;
        let Some(active) = prompt.as_ref() else {
            return;
        };
        if notification.session_id.0.as_ref() != active.session {
            return;
        }
        let sender = active.sender.clone();
        drop(prompt);
        if let Some(update) = translate(notification.update) {
            let _ = sender.send(update).await;
        }
    }
}

fn translate(update: SessionUpdate) -> Option<Update> {
    match update {
        SessionUpdate::AgentMessageChunk(chunk) => text(chunk.content).map(Update::Text),
        SessionUpdate::AgentThoughtChunk(chunk) => text(chunk.content).map(Update::Thought),
        SessionUpdate::ToolCall(call) => Some(Update::Activity(ActivityUpdate {
            call_id: call.tool_call_id.to_string(),
            title: Some(call.title),
            status: status(call.status),
            output: Some(output(call.content)),
        })),
        SessionUpdate::ToolCallUpdate(change) => Some(Update::Activity(ActivityUpdate {
            call_id: change.tool_call_id.to_string(),
            title: change.fields.title,
            status: change.fields.status.and_then(status),
            output: change.fields.content.map(output),
        })),
        _ => None,
    }
}

fn text(block: ContentBlock) -> Option<String> {
    match block {
        ContentBlock::Text(chunk) if !chunk.text.is_empty() => Some(chunk.text),
        _ => None,
    }
}

fn output(content: Vec<ToolCallContent>) -> String {
    content
        .into_iter()
        .filter_map(|block| match block {
            ToolCallContent::Content(content) => text(content.content),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn status(state: ToolCallStatus) -> Option<ExternalStatus> {
    Some(match state {
        ToolCallStatus::Pending => ExternalStatus::Pending,
        ToolCallStatus::InProgress => ExternalStatus::InProgress,
        ToolCallStatus::Completed => ExternalStatus::Completed,
        ToolCallStatus::Failed => ExternalStatus::Failed,
        _ => return None,
    })
}
