# Centralized Tool Interface

## Problem

Miso has a file-tool catalog, but tool registration and execution are spread across
the catalog, Agent, scheduler, Provider request builder, and Session model. File
tools and shell use different validation, execution, result, and progress paths.
Adding a tool currently requires extending tool-specific branches in shared code.

Tool authors need one interface to implement and one registry through which to
expose their tools. File tools and shell tools should register as groups, and an
individual tool should also be registrable on its own. Subsequent tools, including
MCP adapters, must use this same interface.

## Scope

**In scope:**

- A central registry coupling each tool's definition with its implementation.
- Individual registration and registration of tool groups, initially file tools
  (`read`, `write`, `edit`) and shell tools (`shell`).
- One async execution interface, execution context, progress contract, and result
  envelope.
- Migration of the existing file and shell tools onto that interface.
- User-requested `@path` reads through the same registered `read` implementation
  as model-requested reads.
- Registry-driven Provider advertisement and Mode eligibility.
- Generic approval, lifecycle, and persistence integration, with readiness-based
  scheduling and one shared execution limit.
- One new tool-record/result format, without legacy compatibility.

> **Superseded (2026-09-29):** session records now carry a top-level `format: "miso-session-v2"` marker; the `miso-tool-v1` tool-item marker and legacy handling described in this spec were replaced. Older files are not migrated and are skipped or refused with a clear error.

**Out of scope:**

- Implementing question, search, skill, subagent, think, todo, or additional shell
  tools. These will be implemented against this interface separately.
- MCP server configuration, connections, discovery, and execution adapters. MCP
  support comes later and registers through this same registry.
- Plugins, live registry refresh, new interactive UI flows, and new permission
  policies.
- Migration or compatibility decoding of old tool records and results.

## User Stories

### US-1: Register Tools Individually or Together

As a tool author, I want to implement and register a tool so that the Agent can
advertise and execute it without tool-name branches in shared dispatch code.

- Given a valid implementation, individual registration makes its definition and
  executor available through the registry.
- Given a file-tools group, registering that group registers `read`, `write`, and
  `edit` together. The shell-tools group registers independently.
- Both forms of registration use the same validation and duplicate-name rules.
- Bulk registration preserves the supplied order and is atomic: a duplicate name
  or invalid schema rejects the whole submitted group without partial insertion.
- A duplicate within the submitted group is rejected just like a collision with
  an already registered tool.
- A test tool with a runtime-supplied name and schema can be advertised and
  executed without modifying the Agent, scheduler, or Provider adapter.

Priority: must.

### US-2: Execute Through One Protocol

As a runtime maintainer, I want all tools to use a common execution protocol so
that progress, failures, cancellation, and completion have consistent handling.

- Given an eligible registered call, arguments are schema-validated before the
  implementation is invoked.
- The implementation performs semantic validation and resolution inside
  `execute`, then awaits execution permission before performing its action.
- Preparation before the gate is local. External service calls and user
  interaction happen after admission.
- Invalid or ineligible calls settle through the common failure path without
  performing their requested action.
- Every admitted invocation settles once, with a shared terminal result.
- Progress and cancellation use common interfaces.

Priority: must.

### US-3: Preserve File and Shell Guarantees

As a Miso user, I want the new interface to preserve the behavior I rely on.

- File tools retain workspace confinement, bounded reads, atomic mutation
  behavior, and exclusion of simultaneous mutations to the same resolved target.
- Shell retains explicit review of the exact command, timeout, Workspace Root,
  and interpreter that execution will use.
- Approval remains a response-wide batch with an explicit start command after
  all required decisions. Denied calls do not execute. Calls that need no
  approval can run while the batch is being assembled or reviewed.
- The durable execution checkpoint completes before the requested action starts.
- Ready calls run without waiting for earlier unready calls. All tools share
  `tools.limits.concurrent_tools`; approval waits consume no execution slots.
- A later ready mutation may run before an earlier approval-blocked mutation
  to the same file. Waiting for approval does not reserve the target.
- Shell retains bounded output and process cleanup; file cancellation retains
  the commit boundary that allows an already committed mutation to report success.

Priority: must.

### US-4: Persist and Replay the Common Result

As a Miso user, I want completed tool activity to remain correlated and available
for Assistant Continuation and Session replay.

- New-format tool records persist their calls, lifecycle state, and results.
- Stored valid results replay even if the implementation is no longer registered.
- Recovery never reruns stored calls or restores execution approval authority.
- Incompatible old tool records fail loading with a clear format error. They are
  not migrated, silently reinterpreted, or deleted.

Priority: must.

### US-5: Read Files Through One Implementation

As a Miso user, I want `@path` and model-requested file reads to use the same
reader and safeguards.

- Both origins invoke the registered `read` implementation through the execution
  gate and return the same result format.
- Each read reads fresh file contents and computes the source hash. A file
  changed by shell is observed by the next read.
- User-requested reads retain User Turn ownership, scheduling priority,
  cancellation, and transactional submission behavior. They do not join Provider
  approval batches.
- Preserve existing snapshot deduplication and ordinary read-result projection.
  Do not introduce new file-effect tracking or invalidation policies.

Priority: must.

## Constraints

- The Agent owns the Session. Tools do not receive mutable Session access.
- The Provider adapts registry-supplied definitions and results to its wire format;
  it does not construct a separate catalog or append shell specially.
- Definitions and advertisement order remain deterministic.
- Plan Mode continues to advertise only `read`. Code and custom Modes continue
  to advertise all current tools. Eligibility is registration metadata.
- Registry assembly finishes before Agent execution. Names and schemas may be
  constructed at runtime; live changes to the registry are separate work.
- Use existing Rust dependencies and runtime facilities. No tool-framework
  dependency is required.

## Context and Research

The current `ToolCatalog` contains file definitions, compiled JSON Schema
validators, and a fixed `ToolArguments` enum. The scheduler dispatches file
functions and the async shell runner through separate invocation and completion
variants. The Agent assembles Provider calls, resolves file paths, prepares shell
approvals, and persists lifecycle boundaries. Session validation and UI projection
also recognize shell by name.

| Concern | Existing solution | Decision | Current requirement |
|---------|-------------------|----------|---------------------|
| Registration and validation | `src/tool/catalog.rs`: fixed file definitions, validators, and argument variants | modify | Register any implementation individually or as part of a tool group |
| Advertisement | `src/provider/responses_client.rs`: separate catalog and shell definition | modify | Use the same registered definitions for advertisement and execution |
| Mode eligibility | `src/agent/projection.rs`: hard-coded tool-name lists | modify | Derive eligible tools from registration metadata |
| Execution | `src/tool/scheduler.rs`: separate file and shell invocation/completion paths | modify | Schedule all implementations through a common protocol |
| File Reference reads | `src/agent/materialization.rs`: direct read invocation construction | modify | Use the registered reader while retaining User Turn orchestration |
| Approval and call assembly | `src/agent/loop_task.rs`: shell-specific preparation and batch tracking | modify | Coordinate approval requests made during tool execution |
| Results and lifecycle | `src/agent/types.rs`: file text and shell JSON with shell-specific validation | modify | Store one common terminal envelope and lifecycle |
| File safeguards | Workspace resolver and existing read/write/edit implementations | reuse | Preserve confinement, bounds, atomic mutation, and commit-aware cancellation |
| Shell process management | Existing async runner and process cleanup | reuse | Preserve bounded capture and process lifecycle behavior |
| Progress and presentation | Shell-only output events and specialized UI projection | modify | Provide bounded generic progress and result rendering |
| Shared execution contract | No common implementation interface across current tools | new | Implement current and subsequent tools against one contract |
| Legacy result handling | Existing file-text and shell-result paths | delete | Support only the new tool-record/result format |

### Reference Implementations

Research used local checkouts, at these revisions:

| Project | Revision | Relevant source | Lesson |
|---------|----------|-----------------|--------|
| Zerostack | `16fadb3` | `src/agent/builder.rs`, `src/agent/tools/read.rs`, `src/extras/mcp/tool.rs` | Typed built-ins and runtime-defined MCP adapters enter the same `ToolDyn` collection; implementations receive their services through construction |
| Codex | `d7b07d4551` | `codex-rs/tools/src/tool_executor.rs`, `codex-rs/core/src/tools/registry.rs`, `codex-rs/core/src/tools/orchestrator.rs` | Keep definitions tied to executors, with shared invocation context and separate runtime orchestration |
| OpenCode | `5d90f633af` | `packages/opencode/src/tool/tool.ts`, `packages/opencode/src/tool/question.ts`, `packages/opencode/src/session/tools.ts` | Async execution can await permissions or user interaction and return a common result with presentation metadata |

These references do not require a separate preparation method on their basic
tool interface. OpenCode assembles MCP tools through a separate path; Miso's
requirement is to register later MCP tools through the common registry instead.

## Architecture

### Tool Registry and Groups

The registry stores each definition with its implementation and compiled schema.
It is the source of truth for eligible definitions and call lookup.

Registration supports `register(tool)` and `register_all(tools)`. A tool group is
an ordered collection supplied by its owning module: the file-tools module
provides `read`, `write`, and `edit`; the shell-tools module provides `shell`.
Groups compose through the same registration API as individual tools.

Grouping organizes registration. Each member retains its own name, definition,
eligibility, and executor. Registration groups do not introduce namespaces,
execution phases, or separate concurrency pools.

Bulk registration validates the entire incoming collection before inserting any
member. Registration order determines definition order.

### Tool Execution

Each tool supplies a definition and one async execution method. Parsing typed
arguments, semantic validation, path resolution, approval requests, and waiting
for execution permission are parts of execution. There is no `prepare()` method
or tool-author-facing prepared-call abstraction.

The tool retains its resolved values locally across awaits. In particular, the
shell command and authority reviewed by the user are the values subsequently
used by the runner.

Tool-specific dependencies are injected when constructing the implementation.
Before the gate, tools perform only local validation and resolution. After
admission, a future question tool may await an injected question service, and a
subagent tool may await an injected agent service.

Miso owns the implementations and adapters and trusts them to obey the gate
contract. Each future MCP tool registers its definition and a Miso-owned adapter
implementing the common interface. After admission, the adapter calls the MCP
service and converts its response into the common result. The remote tool does
not receive `ToolContext`. This design does not implement MCP discovery,
connections, adapters, or other future services.

### Execution Context and Runtime

The context provides call identity, cancellation, bounded progress reporting,
and an async execution gate. The tool requests permission to perform its action
after validating and resolving inputs, supplying canonical arguments, optional
approval details, and an optional exclusive resource key.

The gate opens after any required approval, scheduling admission, and the Agent's
durable execution checkpoint. Invocation futures can reach the gate without
occupying execution slots. They remain subject to existing call-count and
argument-size limits.

The runtime preserves call correlation and deterministic history order, but
admits calls as soon as their own requirements are satisfied. Earlier unready
calls do not block later ready calls. It collects approval requests into the
response-wide batch and releases those calls only after all decisions are made
and execution is explicitly requested. Calls needing no approval can execute
during response streaming, batch assembly, or review. Failed, denied, or
cancelled calls must unblock batch assembly. A batch larger than the execution
limit must be able to form without deadlock.

Remove read, mutation, and shell execution phases. All executing tools share
`tools.limits.concurrent_tools`, retaining the configured value and current
default of four. Remove the separate shell limit of 20. Approval waits occupy
neither execution slots nor exclusive resources.

File mutations supply the existing resolved mutation key, preventing simultaneous
mutations to the same target. A later ready mutation may execute before an
earlier one awaiting approval; the earlier call acts on the state present when
it executes. File implementations continue to run blocking IO on the blocking
pool; shell continues to use its async runner.

The Agent owns durable lifecycle transitions and continuation. Tools report
through the context and return values rather than mutating Session state.

User-requested `@path` reads use the same registry, gate, reader, and result format
as model-requested reads. Their origin determines User Turn ownership,
transactional submission, and priority when an execution slot becomes available.
They do not preempt running work or mutation commits, and remain independent of
Provider approval batches. Every read reads fresh contents and computes its
source hash. Preserve the existing distinction in projection: `@path` snapshots
may be deduplicated; ordinary model-requested read results are returned normally.
No additional file-effect tracking is introduced.

```text
File-tools group ----+
Shell-tools group ---+--> ToolRegistry --> eligible Provider definitions
Individual tool ----+         |
                              v
Provider call --> lookup + schema validation --> execute(arguments, context)
                                                 |
                                     validate and resolve locally
                                                 |
                                  await runtime execution permission
                                   approval / scheduling / checkpoint
                                                 |
                                          perform tool action
                                                 |
                                   shared progress and terminal result
                                                 |
                                         Agent-owned Session
```

## API Design

The core implementation contract is:

```rust
#[async_trait]
trait Tool: Send + Sync {
    fn definition(&self) -> &ToolDefinition;

    async fn execute(
        &self,
        arguments: serde_json::Value,
        context: ToolContext,
    ) -> Result<ToolOutput, ToolError>;
}
```

- `ToolDefinition` contains an owned name and description, JSON input schema,
  and Mode eligibility. Scheduling does not select tool-specific execution phases.
- `ToolRegistry::register` accepts one implementation.
- `ToolRegistry::register_all` accepts an ordered collection of implementations,
  allowing tool modules to expose their tools as a group.
- Both registration methods return errors for duplicate names or invalid schemas.
- The shared boundary accepts JSON; each implementation owns its typed argument
  structures and semantic validation. The fixed cross-tool argument enum is no
  longer the dispatch contract.
- `ToolContext` identifies the invocation and exposes runtime services. Its
  execution gate must be awaited before the requested action is performed.
- `ToolOutput` contains model-facing text, optional structured data, and optional
  UI metadata. Preserve source-hash metadata needed by File Reference snapshots
  in the common result path.
- `ToolError` distinguishes execution failure, denial, and cancellation, with a
  stable code and message where applicable. Failure codes can describe an
  implementation's domain without extending a central tool-specific error enum.

The runtime normalizes completion into one terminal result envelope and the
corresponding Session status. The envelope distinguishes completion, failure,
denial, cancellation before execution, and interruption during execution. Partial
output may accompany interruption. Cancellation does not overwrite a successful
file mutation that has crossed its commit boundary.

Shell process outcomes, including exit status, timeout, truncation, and captured
streams, are structured result data. Captured streams appear once in Provider
projection, without repeating them in model-facing text. Preserve the current distinction between a
completed process with a nonzero exit status and a failure to execute the tool.

Progress is bounded and ephemeral. The final result is durable. Generic rendering
works for every registered tool; specialized presentation is optional and does
not change dispatch. Provider projection includes model-facing result content
and structured data, excluding UI-only metadata.

## Data Model

Tool Items retain call correlation, arguments, lifecycle state, and the shared
terminal result. Approval requirements and decisions must be represented without
requiring shell-name checks in the common lifecycle.

Use one new tool-record/result format. Remove the old file-text and shell-result
compatibility paths. Incompatible stored tool records fail loading with a clear
format error. Do not migrate, rewrite, or delete them.

> **Superseded (2026-09-29):** the marker is now session-level (`miso-session-v2`); see the note under Scope.

Valid new-format history is self-contained: replay does not depend on registry
membership or invoke the implementation. Recovery settles open work without
re-execution and does not restore approval authority.

## Trade-offs

- A small implementation interface puts coordination in runtime services. The
  runtime must keep approval waits cancellable and permit complete batches to
  form independently of execution concurrency.
- JSON permits runtime-defined tools at the shared boundary. Typed arguments
  remain internal to each implementation, backed by registry schema validation.
- A common envelope standardizes lifecycle and errors while allowing different
  result data for different tools.
- A trait-based registry keeps a tool's definition and implementation together.
  A callback registry was considered, but would spread the contract across
  related callbacks as runtime needs grow.
- A separate preparation method was considered and rejected. Preparation is
  local work inside execution; external services are awaited after admission.
- Readiness-based scheduling removes ordering barriers and allows tool kinds
  to overlap. Same-target mutations remain mutually exclusive, but Provider
  call order is not an execution dependency.
- One shared execution limit replaces separate phase limits, including shell's
  former limit of 20.
- Group registration is collection composition, not a separate execution model.
- Dropping legacy support simplifies storage and presentation at the cost of
  rejecting incompatible saved tool history.

## Validation

- Individual and grouped registration, including stable order and atomic
  rejection of invalid schemas or duplicate names within/across groups.
- Registration and end-to-end execution of a test tool whose name and schema
  are supplied at runtime, without adding shared tool-name branches.
- Registry-based advertisement, Mode filtering, unknown tools, malformed
  arguments, and ineligible calls.
- Shared success/error envelopes and bounded progress for file and shell tools.
- Ready calls bypass approval-blocked or otherwise unready calls, including
  later mutations to the same target; active same-target mutations never overlap.
- One shared concurrency limit across tool kinds, with no slots or resource
  reservations held by approval waits.
- Both read origins use the registered reader and gate, including fresh contents
  and hashes after shell mutations, snapshot projection, User Turn priority,
  cancellation, and transactional submission failures.
- Approval batches larger than the execution limit, denial, cancellation,
  failed validation, and incomplete calls without blocked scheduling.
- Nonapproval calls execute while batch review is pending; approval-required
  calls still require all decisions and the explicit batch start command.
- Persistence failure preventing side effects, immutable reviewed shell inputs,
  file commit races, partial interrupted output, and shell process cleanup.
- Duplicate completion events never execute an invocation twice. The first
  completed arguments remain authoritative; later identical completions log at
  debug and conflicting completions at warning, without raw arguments. Neither
  changes approval facts, cancels execution, or emits a user-facing error.
- New-format persistence and replay, including when an implementation is absent;
  clear rejection of incompatible records; no automatic reruns on recovery.
- Generic result rendering and preservation of the current shell approval and
  output presentation.

After implementation, run the repository's Rust tests, formatting check, and
strict Clippy checks. No implementation tests are required for this design-only
artifact.

## Open Questions

None remaining for this design. MCP integration and the additional tool groups
are separate work against the interface described here.
