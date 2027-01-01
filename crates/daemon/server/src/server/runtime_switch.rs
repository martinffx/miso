//! Switching runtimes moves only the Client that made the selection.
use super::{Action, Attached, Command, Reply, ReplySender, RequestId, attach, moved};
use miso_core::config::{ModelId, Setting};
use miso_core::types::SessionRuntime;

pub(super) async fn select(
    attached: &mut Attached,
    id: RequestId,
    action: &Action,
) -> Option<Reply> {
    let (model, save) = match action {
        Action::SetModel(model) => (model, false),
        Action::SetSetting(Setting::Model(model)) => (model, true),
        _ => return None,
    };
    let (_, _, source) = match attach::attach_snapshot(&attached.feed()).await {
        Ok(snapshot) => snapshot,
        Err(_) => {
            return Some(Reply::Failed {
                message: "Cannot read the active Session".into(),
            });
        }
    };

    let target = model.provider();
    let external = attached.is_acp(&target);
    match source.runtime() {
        SessionRuntime::Native if !external => return None,
        SessionRuntime::Acp { provider, .. } if external && provider == &target => return None,
        SessionRuntime::Acp { provider, .. } if provider == &target => {
            return Some(Reply::Failed {
                message: format!("Restore the ACP profile {provider} before changing its model"),
            });
        }
        _ => {}
    }
    Some(
        switch(attached, id, model, save)
            .await
            .unwrap_or_else(|message| Reply::Failed { message }),
    )
}

async fn switch(
    attached: &mut Attached,
    id: RequestId,
    model: &ModelId,
    save: bool,
) -> Result<Reply, String> {
    let fresh = attached
        .fresh_model(Some(model.clone()))
        .await
        .map_err(|e| e.to_string())?;
    if fresh.store().origin() != attached.store().origin() {
        return Err("Workspace changed while selecting the runtime".into());
    }
    if save {
        let (reply, settled) = ReplySender::channel();
        fresh
            .send(Command::Request {
                request_id: id,
                session_id: fresh.session_id(),
                reply,
                action: Action::SetSetting(Setting::Model(model.clone())),
            })
            .map_err(|e| e.to_string())?;
        match settled
            .await
            .map_err(|_| "The new Session closed during model selection")?
        {
            Reply::Accepted { .. } => {}
            refused => return Ok(refused),
        }
    }
    attached.move_to(fresh);
    Ok(moved(attached))
}
