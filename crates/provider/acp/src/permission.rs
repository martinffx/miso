//! A CLI choice belongs to the prompt and the SDK responder that offered it.
use super::updates::Updates;
use agent_client_protocol::v1::schema::{
    PermissionOptionKind, RequestPermissionOutcome, RequestPermissionRequest,
    RequestPermissionResponse, SelectedPermissionOutcome,
};
use miso_core::acp::Update;
use miso_core::types::{ExternalChoice, ExternalOption, ExternalPermission, ItemId};
use tokio::sync::oneshot;

pub(super) struct Pending {
    offered: Vec<String>,
    reply: oneshot::Sender<Option<String>>,
}

impl Updates {
    /// Register on the dispatch loop, then wait for a Client off that loop.
    /// Dropping the prompt withdraws every outstanding choice.
    pub(super) async fn permission(
        &self,
        request: RequestPermissionRequest,
    ) -> oneshot::Receiver<Option<String>> {
        let (reply, result) = oneshot::channel();
        let mut active = self.0.lock().await;
        let Some(prompt) = active
            .as_mut()
            .filter(|p| p.session == request.session_id.0.as_ref())
        else {
            return result;
        };
        let mut options = Vec::new();
        for offered in request.options {
            let kind = match offered.kind {
                PermissionOptionKind::AllowOnce => ExternalChoice::AllowOnce,
                PermissionOptionKind::AllowAlways => ExternalChoice::AllowAlways,
                PermissionOptionKind::RejectOnce => ExternalChoice::RejectOnce,
                PermissionOptionKind::RejectAlways => ExternalChoice::RejectAlways,
                _ => return result,
            };
            let id = offered.option_id.to_string();
            if id.is_empty()
                || offered.name.trim().is_empty()
                || options.iter().any(|o: &ExternalOption| o.id == id)
            {
                return result;
            }
            options.push(ExternalOption {
                id,
                name: offered.name,
                kind,
            });
        }
        if options.is_empty() {
            return result;
        }
        let id = ItemId::new_v4();
        let title = request
            .tool_call
            .fields
            .title
            .unwrap_or_else(|| request.tool_call.tool_call_id.to_string());
        let offered = options.iter().map(|o| o.id.clone()).collect();
        let update = Update::Permission(ExternalPermission { id, title, options });
        let sender = prompt.sender.clone();
        prompt.permissions.insert(id, Pending { offered, reply });
        drop(active);
        let _ = sender.send(update).await;
        result
    }

    pub(super) async fn answer(&self, id: ItemId, option: Option<String>) -> bool {
        let mut active = self.0.lock().await;
        let Some(prompt) = active.as_mut() else {
            return false;
        };
        let std::collections::hash_map::Entry::Occupied(entry) = prompt.permissions.entry(id)
        else {
            return false;
        };
        if option
            .as_ref()
            .is_some_and(|choice| !entry.get().offered.contains(choice))
        {
            return false;
        }
        entry.remove().reply.send(option).is_ok()
    }
}

pub(super) fn response(option: Option<String>) -> RequestPermissionResponse {
    RequestPermissionResponse::new(match option {
        Some(id) => RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(id)),
        None => RequestPermissionOutcome::Cancelled,
    })
}
