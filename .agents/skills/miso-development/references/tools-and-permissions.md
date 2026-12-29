# Tools and permissions

Decisions: ADR-0001 (approved, unsandboxed shell), ADR-0004 (rules are not a security boundary), ADR-0005 (workspace boundary), ADR-0017 (yolo mode), ADR-0018 (OS-native shell sandbox), ADR-0023 (permissions decide, the sandbox contains), ADR-0007 (minimal scope), ADR-0022 (MCP servers), ADR-0002 (store permissions).

## Tool layer

- `trait Tool` (`crates/core/src/tool/protocol.rs`): `definition()` and `execute(arguments, ToolContext)`. `ToolDefinition` carries `ToolEligibility` (`AllModes` or `NonPlanModes`) and `ToolScope` (`AllSessions` or `RootOnly`; `for_child` in `crates/agent/tools/src/tool/catalog.rs` drops root-only tools).
- `ToolRegistry` (`crates/agent/tools/src/tool/catalog.rs`): `register`, `register_all`, `lookup`, `eligible_definitions`, `for_child`. Argument validation and failures are `ToolError::failure(code, message)`.
- Every tool asks the gate first: `context.permission(GateRequest::new(...)).await?` (`crates/core/src/tool/context.rs`). The scheduler (`crates/agent/tools/src/tool/scheduler.rs`, `Scheduler`) orders calls by arrival, serialises writes by `exclusive_resource`, and supports cancellation (`ToolCancellation`).
- File tools (`read`, `write`, `edit`) are in `crates/agent/tools/src/tool/` and resolve paths through `WorkspaceResolver` (`crates/core/src/workspace.rs`); `skill` is `crates/agent/tools/src/tool/skill.rs`. Agent-owned tools are in `crates/agent/tools/src/tools/`: `shell.rs`, `todo.rs`, `question.rs`, `subagent.rs`.
- Registration happens in `runtime_tools` (`crates/agent/tools/src/tools.rs`) and `delegation_tools` for the root.

## Shell and permissions

- `ShellTool::plan_for` (`crates/agent/tools/src/tools/shell.rs`) asks `ShellPermissions::evaluate` (`crates/core/src/shell_permissions.rs`) for a `Verdict`; only `Verdict::Prompt { offer }` reaches the user. `Verdict::Refused(RefusalReason)` (Yolo Mode on, command unreadable or outside the workspace) never prompts: `ShellTool` turns it into a `yolo_refused` tool failure. Rules are `PermissionRule` values parsed once; sources are Default, Config (`[permissions] shell`), Session (`SessionRuleWriter`). `ShellPermissions` watches one `SessionPermissions { rules, mcp, yolo }` value, which `SessionRuleWriter::sync(&Session)` publishes after every rule or yolo change. `shell_segments.rs` splits a command into word-only segments and fails closed on anything else.
- Workspace boundary (`crates/core/src/workspace_scope.rs`, `WorkspaceScope`, `ReadRoot`): a path outside the Workspace Root always prompts, whichever rule matches (Yolo Mode does not bypass it; it refuses instead, except paths below `/tmp` for a call in an active Sandbox: `evaluate_contained`, ADR-0017 decision 8). It is lexical and is not a sandbox. `[permissions] read_roots` are read-only extras.
- Sandbox (`crates/agent/tools/src/tools/sandbox/`, ADR-0018): `[sandbox] mode` (`SandboxMode`: `on`, `off`) decides only where an allowed Shell Call runs; every model call is gated the same way (ADR-0023). An Unsandboxed Request (`unsandboxed` input, a `Justification`) is gated too, but Default rules never clear it.
- Decisions travel as `Command::ToolApproval { decision: Decision }`; `Remember` adds the offered rules. Rule edits are `AddSessionShellRules` and `RemoveSessionShellRule` (see `agent.md`). Yolo Mode is `Action::SetYolo(bool)`, sent only by the user (`/yolo`, `--yolo`); a child-addressed `SetYolo` is rejected `ChildNotWaiting`.
- MCP (ADR-0022): `crates/agent/tools/src/mcp/` is the only code that imports `rmcp`; `McpTool` (`crates/agent/tools/src/tools/mcp.rs`) is an ordinary `Tool` named `mcp__<server>__<tool>` that asks `ShellPermissions::evaluate_mcp` for an `McpVerdict` (Yolo Mode, then Config and Session `McpRule`s from `crates/core/src/mcp_permissions.rs`) and attaches an `ApprovalSubject::Mcp` only on `Prompt`. `ApprovalSubject` is `Shell`, `Mcp` or `Other`. "Always allow" stores exactly `McpRule::exact(server, tool)`. Session MCP Rules are `SessionField::McpRules` on the root Session (added by `Decision::Remember`, removed by `Action::RemoveSessionMcpRule`). A root's loop owns its servers (`McpServers`, `crates/agent/loop/src/agent_loop/mcp_servers.rs`): it starts them before the first prompt, and only `settle`, called before a turn starts or while none runs, takes in a server change, so a turn's tool list never changes. A reconnect, an `enabled` change and a `.mcp.json` answer reach it as a pending change (`Action::McpServer`, the published config), and `/reload` (`McpServers::reload`) rebuilds the registry over the same connections. Tool schemas from a server are repaired or dropped in `offered_schema`. Never put a configured value in a failure reason or a log line.
- Do not add flag denylists, deny rules or rule precedence: ADR-0004 rejects them.

## Scope (ADR-0007)

The built-in set is `read`, `write`, `edit`, `shell`, `skill`, `todo`, `question`, plus `subagent` for the root (its actions are `start`, `message` and `stop`; a Subagent is never offered it). A new tool must be essential and not expressible as a skill or a subagent; otherwise write a skill under `.agents/skills`.

## Add a tool

Model: the todo tool, commit `2971e7e` (`crates/agent/tools/src/tools/todo.rs`, `crates/core/src/todo.rs`, projection, store, tests, CONTEXT, README).

1. Create `crates/agent/tools/src/tools/<name>.rs` (or `crates/agent/tools/src/tool/` for a Session-independent one) with a `ToolDefinition` (JSON schema with `additionalProperties: false`, eligibility, scope) and `impl Tool`. Decode arguments into a typed value first and return `invalid_arguments` on failure. Call `context.permission` before any effect.
2. Export it in `crates/agent/tools/src/tools.rs` and register it in `runtime_tools`.
3. If the result changes Session state, add the Session field and mutator (copy-on-write, `Same`-aware), persist it in `crates/agent/session/src/session_store.rs` (bump or extend the format with a golden fixture in `crates/agent/session/src/session_store/golden_tests.rs`), and surface it in the projection if the model must see it.
4. Check ADR-0007 first and record the exception in the PR if you widen the set; update the list in that ADR only through a new ADR.
5. Tests: unit tests in the tool file (see `todo.rs`), plus `crates/agent/loop/src/agent_loop/tests/integration/<name>.rs` registered in `crates/agent/loop/src/agent_loop/tests/integration.rs` as `todo.rs` is.
6. Update `crates/agent/CONTEXT.md`, `README.md` and `docs/usage.md`.
