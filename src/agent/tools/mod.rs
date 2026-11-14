pub mod question;
pub mod shell;
pub(crate) mod subagent;
pub mod todo;

#[cfg(test)]
pub fn shell_tools(
    workspace_root: std::path::PathBuf,
    interpreter: std::path::PathBuf,
) -> Vec<std::sync::Arc<dyn crate::tool::Tool>> {
    vec![std::sync::Arc::new(shell::ShellTool::with_permissions(
        workspace_root,
        interpreter,
        crate::project::ClientEnv::capture(),
        &crate::config::ToolLimits::default(),
        crate::agent::shell_permissions::ShellPermissions::prompt_always(),
    ))]
}
