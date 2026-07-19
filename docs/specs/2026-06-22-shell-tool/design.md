# Shell Tool

Status: approved

## Goal

Add a model-facing `shell` tool that executes approved, bounded commands from the current Workspace Root, records durable Tool Items, and returns structured results to Responses-compatible Providers.

## Scope

In scope:

- A reusable Provider-to-Agent tool-call path, including durable call correlation and prompt projection.
- The `shell` schema, approval flow, bounded runtime, durable Tool Items, and shell result rendering.
- Private Unix Session Store permissions for durable shell commands and results.
- End-to-end verification using fake Provider streams.

Out of scope:

- Sandboxing, per-command environment filtering, or persistent authorization grants.
- Arbitrary working directories, stdin, PTYs, interactive sessions, or background-process management.
- User editing of model-proposed commands.
- Native Windows shell support.

## Domain Terms

**Workspace Root**: The canonical directory from which a shell command executes. It is the Git worktree top-level when Miso launches inside Git, otherwise the canonical launch working directory. It is not the `Project`, which is the shared Session Store identity across linked worktrees.

**Shell Call**: One Provider-requested `shell` invocation, correlated by a Provider-issued `call_id` and represented durably by one Tool Item.

**Approval Batch**: All Shell Calls emitted by one Provider response. The user reviews every call before any approved call begins.

## Requirements

### Tool Contract

- The canonical model-facing name is `shell`.
- Input requires `command` and accepts optional `timeout_ms`.
- `command` is valid UTF-8 and at most 4 KiB.
- `timeout_ms` defaults to 120000 and is valid only in `1..=600000`.
- Calls run non-interactively using the user's `$SHELL` with `-c`; no login startup files are loaded. If `$SHELL` is unavailable or cannot be executed, fall back to `/bin/sh`.
- The advertised tool description identifies the resolved shell and states the Workspace Root behavior.
- The Model cannot select a shell, cwd, environment, permission mode, or output budget.

### Approval And Authority

- Every valid Shell Call requires explicit user approval. Commands run unsandboxed with Miso's process authority and inherit its complete environment.
- The UI presents the exact command, requested timeout, Workspace Root, and resolved shell. The entire command is scrollable before a decision.
- The UI shows the unsandboxed-authority warning once per MisoApp run.
- The user may approve or deny each call but cannot edit it. After all calls are decided, a separate explicit confirmation starts approved calls.
- A denied call becomes a durable `Denied` Tool Item and returns a structured denial to the Provider, which may continue the Assistant Turn.
- Agent cancellation while awaiting approval interrupts the Assistant Turn and marks every undecided call Interrupted.

### Execution

- Approved calls from one Approval Batch run concurrently, with at most 20 active calls; larger batches execute in Provider order in waves.
- Calls are independent: failure or non-zero exit of one does not stop others. The Provider receives results only after the complete batch settles.
- Every call has its own POSIX process group. Timeout, cancellation, or orderly shutdown sends `SIGTERM`, waits two seconds, then sends `SIGKILL` if needed.
- On normal shell exit, Miso terminates remaining group members so calls remain one-shot. Cleanup after abrupt Miso termination is best effort only.
- User cancellation during execution stops the whole batch, persists bounded partial output for unfinished calls, marks them Interrupted, and interrupts the Assistant Turn.

### Results And Persistence

- Tool results are stable discriminated JSON stored verbatim in `ToolItem.output` and returned verbatim to the Provider.
- `status: "completed"` contains `stdout`, `stderr`, nullable `exit_code`, nullable `signal`, `timed_out`, `stdout_truncated`, and `stderr_truncated`.
- `status: "denied"` contains a concise denial message.
- `status: "error"` contains a stable code (`invalid_arguments`, `shell_unavailable`, `spawn_failed`, or `io_failed`) and concise message.
- `status: "interrupted"` is durable UI-only state with bounded partial output and is excluded from Prompt Projection.
- Output uses lossy UTF-8. Each call retains at most 4 KiB shared between stdout and stderr: reserve 2 KiB per stream, then let either stream use the other reserve when unused. Truncated streams retain head and tail separated by an omitted-byte-count marker.
- Tool Items gain durable `call_id`, and statuses `AwaitingApproval`, `Denied`, and `Interrupted`.
- Prompt Projection includes call/result pairs for all settled Completed, Denied, and Failed Tool Items. AwaitingApproval, Running, and Interrupted Tool Items are excluded.
- On Session load, stale AwaitingApproval or Running Shell Calls become Interrupted and never restart.

### UI And Privacy

- Completed shell ItemCards render labeled non-empty stdout and stderr sections, then concise exceptional metadata for non-zero exits, signals, timeout, or truncation. Output is rendered only after settlement.
- Remove the nonfunctional `! for bash mode` hint. It is unrelated to the model-facing shell tool.
- On Unix, Session Store directories use `0700` and Session Records use `0600`; existing paths are repaired when accessed.

## Architecture

The Provider normalizes tool-call output into reusable call events. The Agent creates durable Tool Items, waits for user approval, runs approved Shell Calls, and sends settled result envelopes through Prompt Projection. The UI renders Agent-owned Session state and owns no execution authority.

```
Responses ProviderClient -> ProviderEvent -> Agent -> Tool Item -> Approval UI
                                      ^                         |
                                      |---- Prompt Projection <--+--- Shell Runtime
```

The Shell Runtime owns process spawning, process-group lifecycle, bounded capture, and result shaping. The Agent owns approval lifecycle, persistence boundaries, and Provider continuation. The UI owns presentation only.

## Decision Records

- [ADR-0001: Approved unsandboxed shell execution](../../adr/0001-approved-unsandboxed-shell-execution.md)
- [ADR-0002: Private Session Store permissions](../../adr/0002-private-session-store-permissions.md)

## Acceptance Criteria

- Responses-compatible Providers advertise `shell`, normalize tool calls, and receive correlated settled results.
- A Shell Call always runs from the current Workspace Root after explicit approval.
- Denial and runtime errors remain model-visible structured outcomes without executing a command.
- Running commands and descendants are cleaned up on controlled cancellation paths.
- Resumed Sessions render settled Shell Calls and cannot revive stale in-flight work.
- Session Store content and directories are owner-only on Unix.
