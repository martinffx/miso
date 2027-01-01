//! Choose the Session runtime before looking up native credentials.
use super::{ActiveProvider, ProviderPool};
use miso_core::config::{ModelId, ProviderKind, RuntimeKind};
use miso_core::project::ProjectContext;
use miso_core::providers::SessionDriver;
use miso_core::types::SessionRuntime;
use miso_provider_acp::AcpClient;
use miso_session::{Startup, resolve_stored_model};
use std::sync::Arc;

impl ProviderPool {
    pub(crate) async fn runtime(
        &self,
        startup: &Startup,
        default: ModelId,
    ) -> Result<(ModelId, SessionDriver<Arc<ActiveProvider>>), String> {
        let table = self.table();
        let model = match startup.runtime() {
            Some(SessionRuntime::Acp {
                provider,
                session_id,
            }) => {
                let model = startup
                    .model()
                    .cloned()
                    .unwrap_or_else(|| ModelId::from_legacy(provider.clone(), "default"));
                let context = startup.context();
                let client = match table.acp(provider) {
                    Some(profile) => AcpClient::main(
                        profile,
                        context.origin.workspace_root(),
                        &context.env,
                        model.model(),
                        Some(session_id),
                        delegation(context),
                    )
                    .await
                    .map(|client| Box::new(client) as Box<dyn miso_core::acp::AcpClient>),
                    None => Err(format!(
                        "Restore the ACP profile {provider} to reopen this conversation"
                    )),
                };
                return Ok((model, SessionDriver::Acp(client)));
            }
            Some(SessionRuntime::Native) => {
                let model = match startup.model() {
                    Some(stored) => resolve_stored_model(stored, default, &table),
                    None => default,
                };
                if table.acp(&model.provider()).is_some() {
                    return Ok((model, SessionDriver::Acp(Err(
                        "This native Session requires a native model. Open a new Session to use ACP.".into(),
                    ))));
                }
                model
            }
            None => default,
        };
        let driver =
            match ProviderKind::resolve(&model.provider(), &table).map(ProviderKind::runtime) {
                Some(RuntimeKind::Acp(profile)) => {
                    let context = startup.context();
                    let client = AcpClient::main(
                        &profile,
                        context.origin.workspace_root(),
                        &context.env,
                        model.model(),
                        None,
                        delegation(context),
                    )
                    .await?;
                    SessionDriver::Acp(Ok(Box::new(client)))
                }
                _ => SessionDriver::Native(
                    self.get_or_unavailable(&model.provider())
                        .await
                        .map_err(|e| e.to_string())?,
                ),
            };
        Ok((model, driver))
    }
}

// Only root startup enters this factory. Child launch has a separate provider operation.
fn delegation(
    context: &ProjectContext,
) -> Option<(miso_core::acp::Relay, miso_core::acp::Delegation)> {
    miso_tools::listen_for_delegation(miso_agent::delegation_definition(&context.agents)).ok()
}
