//! Choose the Session runtime before looking up native credentials.
use super::{ActiveProvider, ProviderPool};
use miso_core::config::{ModelId, ProviderKind, RuntimeKind};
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
            Some(SessionRuntime::Acp { provider, .. }) => {
                let model = startup
                    .model()
                    .cloned()
                    .unwrap_or_else(|| ModelId::from_legacy(provider.clone(), "default"));
                let reason = if table.acp(provider).is_none() {
                    format!("Restore the ACP profile {provider} to reopen this conversation")
                } else {
                    format!(
                        "The recorded {provider} conversation needs recovery. Its last prompt will not be resent."
                    )
                };
                return Ok((model, SessionDriver::Acp(Err(reason))));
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
                    let client = AcpClient::start(
                        &profile,
                        context.origin.workspace_root(),
                        &context.env,
                        model.model(),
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
