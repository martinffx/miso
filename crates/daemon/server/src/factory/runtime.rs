//! Choose the Session runtime before looking up native credentials.
use super::{ActiveProvider, ProviderPool};
use miso_core::config::{ConfigState, ModelId, ProviderKind};
use miso_core::project::ProjectContext;
use miso_core::providers::SessionDriver;
use miso_core::types::SessionRuntime;
use miso_provider_acp::AcpClient;
use miso_session::resolve_stored_model;
use std::sync::Arc;

impl ProviderPool {
    pub(crate) async fn runtime(
        &self,
        startup: &crate::host::OpenedRoot,
        defaults: &ConfigState,
        selected: Option<ModelId>,
        opening: tokio::sync::watch::Sender<()>,
    ) -> Result<(ModelId, SessionDriver<Arc<ActiveProvider>>), String> {
        let table = self.table();
        let picked = selected.is_some();
        let session = startup.live.session();
        let stored = matches!(startup.session, miso_session::StartupSession::Stored { .. });
        let binding = stored.then(|| session.runtime());
        let model = match (binding, miso_core::session_log::stored_model(session)) {
            (Some(SessionRuntime::Acp { provider, .. }), stored) => stored
                .cloned()
                .unwrap_or_else(|| ModelId::from_legacy(provider.clone(), "default")),
            (Some(SessionRuntime::Native), Some(stored)) => {
                resolve_stored_model(stored, defaults.effective_model(), &table)
            }
            _ => selected.unwrap_or_else(|| defaults.effective_model()),
        };
        let provider = model.provider();
        let driver = match (binding, ProviderKind::resolve(&provider, &table)) {
            (Some(SessionRuntime::Native), Some(ProviderKind::Acp(_))) => {
                SessionDriver::Native(Arc::new(ActiveProvider::Unavailable(
                    "This native Session requires a native model. Open a new Session to use ACP."
                        .into(),
                )))
            }
            (binding, Some(ProviderKind::Acp(profile))) => {
                let recorded = match binding {
                    Some(SessionRuntime::Acp { session_id, .. }) => Some(session_id),
                    _ => None,
                };
                let context = &startup.context;
                // A disconnected Client can abandon a CLI launch before registration.
                let client = tokio::select! {
                    result = AcpClient::main(
                        &profile,
                        context.origin.workspace_root(),
                        &context.env,
                        model.model(),
                        recorded,
                        delegation(self.exe.clone(), context),
                    ) => result,
                    () = opening.closed() => return Err("ACP open abandoned".into()),
                };
                // A failed reopen still offers the transcript. A failed launch leaves the old seat.
                match client {
                    Ok(client) => SessionDriver::Acp(Ok(Box::new(client))),
                    Err(error) if recorded.is_some() => SessionDriver::Acp(Err(error)),
                    Err(error) => return Err(error),
                }
            }
            (Some(SessionRuntime::Acp { .. }), _) => SessionDriver::Acp(Err(format!(
                "Restore the ACP profile {provider} to reopen this conversation"
            ))),
            _ => {
                // An explicit switch needs credentials. A normal open can show a setup hint.
                let native = if picked {
                    self.get(&provider).await
                } else {
                    self.get_or_unavailable(&provider).await
                };
                SessionDriver::Native(native.map_err(|e| e.to_string())?)
            }
        };
        Ok((model, driver))
    }
}

// Only root startup enters this factory. Child launch has a separate provider operation.
fn delegation(
    exe: std::path::PathBuf,
    context: &ProjectContext,
) -> Option<(miso_core::acp::Relay, miso_core::acp::Delegation)> {
    miso_tools::listen_for_delegation(exe, miso_agent::delegation_definition(&context.agents)).ok()
}
