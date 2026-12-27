//! Aliases for the Agent's crates while the Daemon and ACP wait in `src/`.

#[cfg(test)]
pub(crate) mod agent_loop {
    pub(crate) use miso_agent::{
        LoopConfig, LoopWiring, McpServers, agent_task_with_subagents, run_agent_loop,
    };
    pub(crate) mod harness {
        pub(crate) use miso_agent::{HoldTool, LoopHarness};
        pub(crate) mod follower {
            pub(crate) use miso_agent::Follower;
        }
        pub(crate) mod turns {
            pub(crate) use miso_agent::{inert_child, model, run_turn, switch_to};
        }
    }
    pub(crate) mod feed_driver {
        pub(crate) use miso_agent::{LoopFeed, Scenario};
    }
}
pub(crate) mod command {
    pub(crate) use miso_agent::Command;
    pub(crate) mod submission {
        pub(crate) use miso_agent::{ResolvedSubmission, resolve_submission};
    }
}
#[cfg(test)]
pub(crate) mod file_reference {
    pub(crate) use miso_agent::{
        ParsedFileReference, parse_file_references, parse_file_references_with_catalog,
    };
}
pub(crate) mod config_owner {
    pub(crate) use miso_agent::ConfigOwner;
}
#[cfg(test)]
pub(crate) mod fake_providers {
    pub(crate) use miso_agent::FakeProviders;
}
pub(crate) mod live_session {
    pub(crate) use miso_core::session_log::{LOG_WRITE_FAILED, stored_model};
    #[cfg(test)]
    pub(crate) use miso_session::LiveSession;
    #[cfg(test)]
    pub(crate) use miso_session::add_turn;
    pub(crate) use miso_session::{LiveSessionError, StartupSessionMode, resolve_stored_model};
    pub(crate) mod attach {
        pub(crate) use miso_core::session_log::SessionUpdate;
        pub(crate) use miso_session::{Attachment, ChildFeeds, FeedHandle, Lagged, Start};
    }
}
pub(crate) use miso_core::mcp_permissions;
pub(crate) use miso_core::projection;
pub(crate) use miso_core::protocol;
pub(crate) use miso_core::question;
pub(crate) mod reload {
    pub(crate) use miso_agent::RootReload;
}
pub(crate) mod root {
    pub(crate) use miso_agent::{Root, RootClose, RootSpec, start_root};
}
pub(crate) use miso_core::definitions;
pub(crate) use miso_core::replica;
pub(crate) use miso_core::shell_permissions;
pub(crate) mod shell {
    #[cfg(test)]
    pub(crate) use miso_core::shell::Justification;
    pub(crate) use miso_core::shell::ShellOutputChunk;
    #[cfg(test)]
    pub(crate) use miso_core::shell::ShellResult;
    #[cfg(test)]
    pub(crate) use miso_tools::shell_tool_definition;
}
pub(crate) use miso_core::todo;
pub(crate) mod tools {
    #[cfg(test)]
    pub(crate) use miso_tools::{shell_tools, test_registry, workspace_tools};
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
}
pub(crate) use miso_core::types;
pub(crate) use miso_core::workspace_scope;
