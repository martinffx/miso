//! `/reload` in a live root loop: swaps the catalogs, limits, tools and rules for future turns
//! and tool calls, keeps the MCP servers running, and brings the Active Choice, Auto Approval and
//! child Coordinator in line.

use super::active_choice::Change;
use super::{
    CallStage, LoopEnv, LoopRole, LoopState, Next, Provider, activate_session_rules, config_saves,
    review_outcomes,
};
use crate::command::Command;
use crate::reload::RootReload;
use crate::subagents::CoordinatorUpdate;
use crate::tools::subagent::delegation_tools;
use miso_core::protocol::AgentError;
use miso_core::shell_permissions::{LoopRules, ShellPermissions};
use miso_core::workspace_scope::WorkspaceScope;
use miso_session::LiveSession;
use miso_tools::{ShellGate, runtime_tools};
use std::sync::Arc;
use tokio::sync::mpsc;

/// Applies `reload` to a root loop. Work already in flight keeps its old tools and rules; the
/// next Provider call and tool call read the new `LoopEnv` and registry.
pub(super) async fn apply<P: Provider + Send + Sync + 'static>(
    role: &mut LoopRole,
    live: &mut LiveSession,
    state: &mut LoopState<P>,
    reload: RootReload,
    stage: CallStage,
    command_rx: &mut mpsc::UnboundedReceiver<Command>,
) -> Result<Next, AgentError> {
    let LoopState {
        work,
        saves,
        call,
        choice,
        auto_approval,
        auto_approval_toggle,
        scope,
        mcp,
        reload_epoch,
        held_reloads,
        ..
    } = state;

    // A save may have been published since the command was sent, so its copy can be older.
    let config = saves.newest().unwrap_or(reload.config);
    config_saves::publish(live, mcp, config.clone()).await;
    let workspace_root = scope.workspace_root.clone();
    let (permissions, rules) = {
        let (reader, writer) = ShellPermissions::new(
            reload.shell_rules.clone(),
            live.session().shell_rules().clone(),
            WorkspaceScope::new(workspace_root.clone()).with_read_roots(&reload.read_roots),
        );
        let reader = reader.with_config_mcp(reload.config_mcp_rules.clone());
        let rules = LoopRules::Root { reader, writer };
        activate_session_rules(&rules, live.session());
        let reader = rules
            .reader()
            .expect("a root reload always has a rules reader")
            .clone();
        (reader, Arc::new(rules))
    };
    let mut registry = runtime_tools(
        workspace_root,
        reload.context.env.shell(),
        reload.context.env.clone(),
        &reload.tool_limits,
        reload.context.skills.clone(),
        &reload.read_roots,
        ShellGate {
            permissions: permissions.clone(),
            sandbox: reload.sandbox.clone(),
        },
    )?;
    if let Some(children) = role.root_subagents() {
        registry
            .register_all(delegation_tools(&reload.context.agents, children.binding()))
            .map_err(|error| AgentError::Config(error.to_string()))?;
    }
    let new_env = LoopEnv {
        catalog: Some(reload.context.agents.clone()),
        instruction_set: Arc::new(reload.context.instructions.clone()),
        tool_limits: reload.tool_limits.clone(),
        skills: reload.context.skills.clone(),
        rules,
    };
    if let Some(children) = role.root_subagents_mut()
        && let Err(error) = children
            .reload(CoordinatorUpdate {
                catalog: reload.context.agents.clone(),
                limits: reload.tool_limits.clone(),
                max_concurrent: reload.max_children,
                shell_rules: permissions.clone(),
            })
            .await
    {
        tracing::warn!(%error, "subagent coordinator did not take the reloaded values");
    }
    work.reload_limits(&reload.tool_limits);
    // Before the new Mode is logged, so that a restart meanwhile does not continue the plan turn
    // in it.
    if choice.mode().id() == "plan"
        && choice
            .reloaded_mode(&reload.prompt_modes, &config)
            .is_some()
    {
        super::command::exit_plan(live, work, call, stage).await?;
    }
    let pending_model = choice.apply_reloaded(
        reload.prompt_modes,
        &config,
        &reload.changed_providers,
        live,
    );
    if let Some(model) = pending_model {
        let wait = super::command::switch_wait(
            stage,
            command_rx,
            role,
            new_env.skills.as_ref(),
            live,
            work,
            call,
            held_reloads,
        );
        if wait.is_some() && choice.set_model(model, wait, live).await == Change::Shutdown {
            return Ok(Next::Shutdown);
        }
    }
    review_outcomes::apply_on_reload(live, auto_approval.as_ref(), auto_approval_toggle.as_ref());
    mcp.reload(Arc::new(registry), permissions);
    state.env = new_env;
    state.reload_epoch = reload_epoch.saturating_add(1);
    Ok(Next::Continue)
}
