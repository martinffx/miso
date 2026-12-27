//! The Subagent tool, and aliases for the tools in `miso-tools` while their users wait in `src/`.

pub(crate) mod subagent;

pub(crate) use miso_tools::{ShellGate, runtime_tools};
#[cfg(test)]
pub(crate) use miso_tools::{shell_tools, test_registry, test_registry_at, workspace_tools};

pub(crate) mod mcp {
    pub(crate) use miso_tools::{McpCaller, ServerTools, adapt_tools};
}
#[cfg(test)]
pub(crate) mod question {
    pub(crate) use miso_tools::QuestionTool;
}
pub(crate) mod sandbox {
    pub(crate) mod launch {
        pub(crate) use miso_tools::ShellSandbox;
    }
    pub(crate) mod plan {
        #[cfg(test)]
        pub(crate) use miso_tools::Availability;
        pub(crate) use miso_tools::Backend;
    }
    #[cfg(test)]
    pub(crate) mod policy {
        pub(crate) use miso_tools::SandboxPolicy;
    }
    pub(crate) mod probe {
        #[cfg(test)]
        pub(crate) use miso_tools::availability;
        pub(crate) use miso_tools::shell_sandbox;
    }
}
#[cfg(test)]
pub(crate) mod shell {
    pub(crate) use miso_tools::ShellTool;
}
#[cfg(test)]
pub(crate) mod todo {
    pub(crate) use miso_tools::TodoTool;
}
