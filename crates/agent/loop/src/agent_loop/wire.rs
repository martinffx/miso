//! Gives a root's loop its Subagent Coordinator, delegation tools, shell rules and Auto Approval.

use super::*;

/// A native Main over the same wiring as an ACP Main.
#[cfg(any(test, feature = "test-support"))]
pub async fn agent_task_with_subagents<P: Provider + Send + Sync + 'static>(
    config: LoopConfig<P>,
    providers: SharedProviders<P>,
    catalog: Arc<AgentCatalog>,
    max_children: usize,
    shell_permissions: ShellPermissions,
    rule_writer: SessionRuleWriter,
) -> Result<(), AgentError> {
    run_agent_loop(wire_root(
        config,
        providers,
        catalog,
        max_children,
        shell_permissions,
        rule_writer,
    )?)
    .await
    .map(|_| ())
}

/// Both Main drivers own the same Coordinator and Execution Gate.
pub(crate) fn wire_root<P: Provider + Send + Sync + 'static, D>(
    config: LoopConfig<P, D>,
    providers: SharedProviders<P>,
    catalog: Arc<AgentCatalog>,
    max_children: usize,
    shell_permissions: ShellPermissions,
    rule_writer: SessionRuleWriter,
) -> Result<LoopConfig<P, D>, AgentError> {
    let admission = miso_tools::SharedAdmission::new(config.limits.concurrent_tools);
    let child_shell_rules = shell_permissions.clone();
    let store = config.live.store().clone();
    let child_feeds = config.live.feed_handle().children();
    let child_admission = admission.clone();
    let child_providers = Arc::clone(&providers);
    let child_models = config.wiring.models.clone();
    let child_env = config.wiring.env.clone();
    // Without a config there is no Decision Model, so the root has no Auto Approval to toggle.
    let (auto_approval, auto_approval_toggle) = match config.wiring.config.as_ref() {
        Some(follow) => {
            let (auto, toggle) =
                AutoApproval::from_providers(Arc::clone(&providers), &follow.owner());
            (Some(auto), Some(toggle))
        }
        None => (None, None),
    };
    let child_auto_approval = auto_approval.as_ref().map(AutoApproval::for_children);
    let coordinator = SubagentCoordinator::new(
        CoordinatorConfig {
            delegating_session_id: config.live.session().id(),
            env: child_env,
            store,
            catalog: catalog.clone(),
            limits: config.limits.clone(),
            admission: child_admission,
            max_concurrent: max_children,
            shell_rules: child_shell_rules,
            models: child_models,
            auto_approval: child_auto_approval,
        },
        child_providers,
        child_feeds,
    );
    let subagents = RootSubagents::new(coordinator);
    let mut registry = (*config.registry).clone();
    registry
        .register_all(delegation_tools(&catalog, subagents.binding()))
        .map_err(|error| AgentError::Config(error.to_string()))?;
    Ok(LoopConfig {
        registry: Arc::new(registry),
        wiring: LoopWiring {
            admission: Some(admission),
            catalog: Some(catalog),
            subagents: Some(subagents),
            rules: LoopRules::Root {
                reader: shell_permissions,
                writer: rule_writer,
            },
            provider_switch: Some(providers),
            handoff: None,
            auto_approval,
            auto_approval_toggle,
            ..config.wiring
        },
        // The root builds its own wiring above, keeping the caller's config and close.
        ..config
    })
}
