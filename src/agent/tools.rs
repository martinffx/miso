use crate::agent::tools::sandbox::launch::ShellSandbox;
use crate::tool::ToolRegistry;
use miso_core::config::ToolLimits;
use miso_core::protocol::AgentError;
use miso_core::shell_permissions::ShellPermissions;
use miso_core::workspace_scope::ReadRoot;
use std::path::PathBuf;
use std::sync::Arc;

pub(crate) mod mcp;
pub mod question;
pub(crate) mod sandbox;
pub mod shell;
pub mod shell_input;
pub(crate) mod subagent;
pub mod todo;

/// What gates and contains a Session's Shell Calls: the Permission Rules and the Sandbox.
pub(crate) struct ShellGate {
    pub(crate) permissions: ShellPermissions,
    pub(crate) sandbox: Arc<ShellSandbox>,
}

/// The tools the Agent loop runs, scoped to a Workspace Root and Client Environment.
pub(crate) fn runtime_tools(
    workspace_root: PathBuf,
    shell: PathBuf,
    env: miso_core::project::ClientEnv,
    tool_limits: &ToolLimits,
    skills: Arc<miso_core::skills::SkillCatalog>,
    config_read_roots: &[ReadRoot],
    shell_gate: ShellGate,
) -> Result<ToolRegistry, AgentError> {
    let mut registry = ToolRegistry::default();
    let protected = shell_gate
        .sandbox
        .protected_from_file_tools(&workspace_root, &env);
    registry
        .register_all(
            crate::tool::file_tools_with(
                &workspace_root,
                tool_limits,
                &skills
                    .read_roots()
                    .map(std::path::Path::to_path_buf)
                    .chain(
                        config_read_roots
                            .iter()
                            .map(|root| root.path().to_path_buf()),
                    )
                    .collect::<Vec<_>>(),
                protected,
            )
            .map_err(|e| AgentError::Config(format!("{e:?}")))?,
        )
        .map_err(|e| AgentError::Config(e.to_string()))?;
    registry
        .register(Arc::new(
            crate::agent::tools::shell::ShellTool::with_sandbox(
                workspace_root.clone(),
                shell.clone(),
                env,
                tool_limits,
                shell_gate.permissions,
                shell_gate.sandbox,
            ),
        ))
        .map_err(|e| AgentError::Config(e.to_string()))?;
    registry
        .register(Arc::new(crate::tool::SkillTool::new(skills, tool_limits)))
        .map_err(|e| AgentError::Config(e.to_string()))?;
    registry
        .register(Arc::new(crate::agent::tools::todo::TodoTool::default()))
        .map_err(|e| AgentError::Config(e.to_string()))?;
    registry
        .register(Arc::new(crate::agent::tools::question::QuestionTool::new()))
        .map_err(|error| AgentError::Config(error.to_string()))?;
    Ok(registry)
}

/// The registry for a workspace with every Shell call prompting, for callers outside the crate
/// that have no permission rules to carry.
pub fn workspace_tools(
    workspace_root: PathBuf,
    shell: PathBuf,
    tool_limits: &ToolLimits,
    skills: Arc<miso_core::skills::SkillCatalog>,
) -> Result<Arc<ToolRegistry>, AgentError> {
    runtime_tools(
        workspace_root,
        shell,
        miso_core::project::ClientEnv::capture(),
        tool_limits,
        skills,
        &[],
        ShellGate {
            permissions: ShellPermissions::prompt_always(),
            sandbox: Arc::new(ShellSandbox::Off),
        },
    )
    .map(Arc::new)
}

#[cfg(test)]
pub fn shell_tools(
    workspace_root: std::path::PathBuf,
    interpreter: std::path::PathBuf,
) -> Vec<std::sync::Arc<dyn crate::tool::Tool>> {
    vec![std::sync::Arc::new(shell::ShellTool::with_permissions(
        workspace_root,
        interpreter,
        miso_core::project::ClientEnv::capture(),
        &miso_core::config::ToolLimits::default(),
        miso_core::shell_permissions::ShellPermissions::prompt_always(),
    ))]
}

#[cfg(test)]
pub(crate) fn test_registry() -> crate::tool::ToolRegistry {
    test_registry_at(std::path::Path::new("."))
}

#[cfg(test)]
pub(crate) fn test_registry_at(root: &std::path::Path) -> crate::tool::ToolRegistry {
    let mut registry = crate::tool::ToolRegistry::default();
    registry
        .register_all(
            crate::tool::file_tools(root, &miso_core::config::ToolLimits::default()).unwrap(),
        )
        .unwrap();
    registry
        .register_all(shell_tools(
            std::env::current_dir().unwrap(),
            miso_core::project::ClientEnv::capture().shell(),
        ))
        .unwrap();
    registry
        .register(std::sync::Arc::new(todo::TodoTool::default()))
        .unwrap();
    registry
}

#[cfg(test)]
pub(crate) fn prompt_projection_for_pending_call_with_instructions(
    mode: &miso_core::prompt::PromptMode,
    instructions: &miso_core::instructions::InstructionSet,
    session: &miso_core::types::Session,
    registry: &crate::tool::ToolRegistry,
) -> miso_core::projection::PromptProjection {
    miso_core::projection::prompt_projection_with_limits(
        mode,
        instructions,
        session,
        registry.eligible_definitions(mode.id()).cloned().collect(),
        &miso_core::config::ToolLimits::default(),
    )
}

#[cfg(test)]
mod projection_tests;
