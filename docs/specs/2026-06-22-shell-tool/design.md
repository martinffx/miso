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
- Native Windows support. Miso is a Unix-only binary and fails compilation on non-Unix targets.

## Domain Terms

**Workspace Root**: The canonical root for file tools, the file picker, and shell command execution. It is the Git worktree top-level when Miso launches inside Git, otherwise the canonical launch working directory. It is not the `Project`, which is the shared Session Store identity across linked worktrees.

**Shell Call**: One Provider-requested `shell` invocation, correlated by a Provider-issued `call_id` and represented durably by one Tool Item.

**Approval Batch**: All Shell Calls emitted by one Provider response. The user reviews every call before any approved call begins.

## Requirements

### Tool Contract

- The canonical model-facing name is `shell`.
- Input requires `command` and accepts optional `timeout_ms`.
- `command` is valid UTF-8 and at most 4 KiB.
- `timeout_ms` defaults to 120000 and is valid only in `1..=600000`.
- Before approval, Miso resolves the interpreter from a non-empty `$SHELL`, defaulting to `/bin/sh` only when `$SHELL` is absent or empty. Calls run non-interactively with that resolved interpreter and `-c`; no login startup files are loaded. If the resolved interpreter cannot be executed, the call fails without trying another interpreter.
- Commands are canonicalized before persistence, approval, and execution by removing control characters other than tab and newline. The same canonical bytes are persisted and passed to the interpreter. The terminal approval view expands literal tabs to spaces for safe, predictable display and labels that transformation; this accepted visual mismatch does not alter execution.
- The advertised tool description identifies the resolved shell and states the Workspace Root behavior.
- The Model cannot select a shell, cwd, environment, permission mode, or output budget.

### Approval And Authority

- Every valid Shell Call requires explicit user approval. Commands run unsandboxed with Miso's process authority and inherit its complete environment.
- The Agent emits an immutable Approval Batch DTO containing each Tool Item identity, canonical command, requested timeout, decision, Workspace Root, and resolved shell. The UI presents that Agent-owned data and has no independent execution context. Non-UTF-8 Unix execution paths use a reversible `unix-bytes:` hexadecimal representation rather than lossy text; valid UTF-8 paths that occupy a reserved encoding namespace are escaped as `utf8-bytes:`.
- The entire command is scrollable before a decision. Literal tabs display as spaces, as stated by the approval label.
- The UI keeps the unsandboxed-authority warning visible throughout the first approval batch of each MisoApp run, including redraws and decision changes. Later batches omit it.
- The user may approve or deny each call but cannot edit it. Approval is persisted as a durable `Approved` state. If persistence fails, the Agent retains the prior `AwaitingApproval` state, reports the failure, and accepts a retry. After all calls are decided, a separate explicit confirmation starts approved calls.
- A denied call becomes a durable `Denied` Tool Item and returns a structured denial to the Provider, which may continue the Assistant Turn.
- Agent cancellation while awaiting approval interrupts the Assistant Turn and marks every undecided call Interrupted.

### Execution

- Approved calls from one Approval Batch run concurrently, with at most 20 active calls; larger batches execute in Provider order in waves.
- Calls are independent: failure or non-zero exit of one does not stop others. The Provider receives results only after the complete batch settles.
- Every call uses Tokio with process-wrap's process-group and kill-on-drop wrappers. Completion, timeout, cancellation, and task drop attempt immediate group termination through the library. Reaping and output draining are bounded. Cleanup is best effort: detached descendants, OS-denied signals, and abrupt Miso termination can prevent it. Miso does not enumerate descendants or verify that every process has died. Cleanup failures are logged separately without replacing a completed command's output or exit status.
- Dropping an in-process shell task performs immediate best-effort process-group cleanup. Cleanup after abrupt Miso process termination remains best effort only.
- User cancellation during execution stops the whole batch, persists bounded partial output for unfinished calls, marks them Interrupted, and interrupts the Assistant Turn.

### Results And Persistence

- Tool results are stable discriminated JSON stored verbatim in `ToolItem.output` and returned verbatim to the Provider.
- `status: "completed"` contains `stdout`, `stderr`, nullable `exit_code`, nullable `signal`, `timed_out`, `stdout_truncated`, and `stderr_truncated`.
- `status: "denied"` contains a concise denial message.
- `status: "error"` contains a stable code (`invalid_arguments`, `unknown_tool`, `shell_unavailable`, `spawn_failed`, or `io_failed`) and concise message. Unknown codes are rejected when a Session is loaded.
- `status: "interrupted"` is durable UI-only state with bounded partial output and is excluded from Prompt Projection.
- Output uses lossy UTF-8. After conversion, each call retains at most 4 KiB shared between stdout and stderr: reserve 2 KiB per stream, then let either stream use the other reserve when unused. Truncated streams retain head and tail separated by an omitted-byte-count marker.
- While a call runs, the UI may receive an ephemeral tail containing at most 2 KiB and 10 lines across both streams. Live tails are never persisted or projected to the Provider.
- Tool Items gain durable `call_id`, and statuses `AwaitingApproval`, `Approved`, `Denied`, and `Interrupted`.
- Prompt Projection includes call/result pairs for all settled Completed, Denied, and Failed Tool Items. AwaitingApproval, Running, and Interrupted Tool Items are excluded.
- On Session load, stale AwaitingApproval, Approved, or Running Shell Calls become Interrupted with structured output and never restart. Restored execution always requires a new Provider call and approval.
- Session validation rejects open Tool Items inside terminal Assistant Turns and rejects shell-only lifecycle states on other tool kinds.

### UI And Privacy

- Running shell ItemCards render the bounded ephemeral output tail. Ready output events are coalesced into one projection update per UI draw. Settled ItemCards stop rendering stream contents and show only concise exceptional metadata for non-zero exits, signals, timeout, or truncation; durable stream contents remain available to Provider projection.
- Remove the nonfunctional `! for bash mode` hint. It is unrelated to the model-facing shell tool.
- On Unix, Session Store directories use `0700` and Session Records use `0600`; existing paths are repaired when accessed. Permission repair rejects observed symlinks and avoids changing modes that are already compliant.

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
- The approved canonical command and resolved interpreter are the pair used for execution; Miso never retries with a different interpreter. The approval renderer's documented tab expansion is display-only.
- Denial and runtime errors remain model-visible structured outcomes without executing a command.
- Controlled cancellation attempts library-managed group termination; regression tests cover ordinary descendants, bounded waiting, and completed results surviving cleanup errors.
- Resumed Sessions render settled Shell Calls and cannot revive stale in-flight work.
- Live shell output remains bounded and ephemeral while restored settled output renders from the durable result.
- Session Store content and directories are owner-only on Unix.
