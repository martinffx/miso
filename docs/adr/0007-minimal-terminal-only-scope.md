# ADR-0007: Miso Stays Minimal, Terminal-Only, And Plugin-Free

## Status

Accepted. Amended by [ADR-0015](0015-agent-daemon-and-client-protocol.md): Miso ships a terminal client, and the Agent daemon makes other clients, including graphical ones, possible but not promised. The rest stands.
Amended by [ADR-0022](0022-mcp-servers.md): MCP servers defined in `miso.toml`, and in a repository's `.mcp.json` once the user approves it, are supported. Their tools register through the common tool registry and are not part of the built-in set above.
Amended by [ADR-0024](0024-fullscreen-mode.md): the interface keeps Claude Code's shape, but fills the alternate screen and scrolls the conversation itself by default instead of writing it to native scrollback.

## Context

Other coding-agent harnesses grow GUI apps, bundled skills and workflows, and plugin
systems. Miso exists as the opposite: a lightweight, keyboard-first agent where the
user's own agents, skills and prompts are the harness. Without a written scope, each
feature request erodes that.

## Decision

- **Terminal only.** Miso is a TUI. There is no GUI, and none is planned.
- **Keyboard first.** Every feature must be reachable from the keyboard in the
  terminal.
- **Claude Code's interface is the reference.** The UI follows its inline style: a
  Composer at the bottom, with everything else in native scrollback.
- **Borrow selectively.** Good ideas from other harnesses are welcome when they pass
  the rules in this ADR; they are adapted, not imported wholesale.
- **Minimal built-in tools.** The set is `read`, `write`, `edit`, `shell`, `skill`,
  `todo`, `question` (plus `subagent` for the root). A new tool
  must be essential and impossible to express as a skill or a subagent.
- **Extend through four routes only:** subagents, skills, system prompts (Modes and
  `AGENTS.md`), and MCP servers once supported. MCP tools register through the
  common tool registry (see the centralized tool interface spec).
- **No plugin API.** Miso will not load third-party code.
- **No bundled opinions.** Miso ships no built-in skills, workflows or agents beyond
  the minimal `general` agent and the `code` and `plan` Modes.

## Consequences

- Requests for a GUI, a plugin mechanism, or bundled workflows are declined.
- Convenience features are judged against "could a skill or subagent do this?"
  before becoming a tool.
- The README states these principles, so users know what Miso will not become.
