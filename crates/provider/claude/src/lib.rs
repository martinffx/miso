//! The provider that serves Miso's model calls through the user's own Claude Code. Among Miso
//! crates it depends only on `miso-core`, over `claude-agent`.

mod claude_agent;

// `::` names the crate: the module above has the same name.
pub use ::claude_agent::stop_all_claude_processes;
pub use claude_agent::{ClaudeAgentProvider, credential_status};

#[cfg(any(test, feature = "test-support"))]
pub use claude_agent::fake_claude::{
    FakeClaude, Given, Start, calls, calls_and_carries_on, calls_and_gives_up, refused, says,
    says_to, then_dies,
};
#[cfg(any(test, feature = "test-support"))]
pub use claude_agent::history::{CONTINUE, CallResult, Next, Seen, replay};
