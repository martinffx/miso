# Read, Write, And Edit Tools

Status: approved

## Problem

Miso is a terminal coding-agent interface, but its Agent cannot inspect or modify
the workspace. The Provider layer already normalizes Responses function-call
events and the Session model already has durable Tool Items, yet the Agent ignores
those events and cannot advertise, execute, persist, or return tools.

Users need the Agent to safely read and modify text files in the workspace without
falling back to shell execution. Tool activity must remain durable, visible in the
UI, and available to the Provider for an automatic Assistant Continuation.

## Scope

**In scope:**

- End-to-end `read`, `write`, and `edit` function tools.
- Provider tool-definition advertisement and native Responses call/output replay.
- Full runtime JSON Schema validation of model arguments, followed by typed and
  semantic validation.
- Workspace-rooted path confinement, including traversal and symlink-escape
  rejection.
- UTF-8 text file reads, writes, and exact text edits.
- Eager tool execution after completed arguments arrive.
- Arrival-ordered read/mutation execution phases.
- Durable Tool Item correlation, lifecycle checkpoints, recovery, and UI snapshots.
- Automatic Assistant Continuations after the Provider response and all requested
  tools settle.
- Tool visibility policy: Plan Mode gets `read`; Code Mode and custom Modes get
  `read`, `write`, and `edit`.

**Out of scope:**

- Interactive approvals and external-path access.
- Directory listings, binary files, images, PDFs, and attachments.
- Shell execution.
- Fuzzy or hash-based editing.
- `apply_patch`, moves, deletes, undo, formatter, LSP, and watcher integration.
- Plugin tools, user-configured tool policies, and Mode-specific custom policies.
- OS sandboxing or hostile-local-process filesystem isolation.

## User Stories

### US-1: Read Workspace Files

As a user, I want the Agent to read UTF-8 text files so it can inspect the
codebase.

- Given a valid workspace file, when `read` runs, then it returns bounded,
  line-numbered text using optional 1-based `offset` and `limit`.
- Given a directory, invalid UTF-8 file, missing file, oversized file, or
  out-of-workspace path, then it returns a clear tool failure without exposing
  content.
- Priority: must.

### US-2: Create Or Replace Files

As a user, I want the Agent to write complete file contents so it can create
generated files or intentionally replace existing files.

- Given a valid workspace path, when `write` runs, then it creates missing parent
  directories and creates or overwrites the target atomically.
- Given an invalid or out-of-workspace path, then no file is changed and the
  failure is returned to the Provider.
- Priority: must.

### US-3: Edit Exact Text

As a user, I want the Agent to replace exact text so it can make focused changes
without rewriting a whole file.

- Given exactly one match, when `edit` runs, then only that occurrence is
  replaced.
- Given multiple matches and `replace_all = true`, then every exact,
  non-overlapping match is replaced.
- Given zero matches, ambiguous matches without `replace_all`, identical old/new
  strings, or changed source content before commit, then the file remains
  unchanged and the tool fails clearly.
- Priority: must.

### US-4: Confine Tools To The Workspace

As a user, I want filesystem tools restricted to Miso's Workspace Root
so model-generated paths cannot access unrelated files.

- Relative paths resolve from the Workspace Root (the Git worktree root, or canonical launch directory outside Git).
- Absolute paths are accepted only when canonically contained within that
  directory.
- Traversal and symlink escapes are rejected.
- Tools execute automatically inside this boundary without approval prompts.
- Priority: must.

### US-5: Complete The Provider Tool Loop

As a user, I want Miso to execute requested tools and let the Agent continue from
their results.

- Tool definitions are advertised to supported Providers.
- Streamed calls become durable Tool Items correlated by Provider call identity.
- A call becomes schedulable when its arguments are complete and valid.
- Completed and failed outputs return as native function-call outputs.
- The same Assistant Turn continues until the Provider produces a final response
  without tool calls.
- Priority: must.

### US-6: Schedule Calls Deterministically

As a user, I want independent calls to run efficiently without read/write races.

- Calls are partitioned into contiguous read and mutation phases in Provider
  order.
- Reads within a read phase run concurrently.
- Mutations to distinct canonical targets run concurrently.
- Mutations to the same canonical target run sequentially in Provider order.
- Read and mutation phases never overlap.
- Results are projected back to the Provider in original Provider-call order.
- Priority: must.

### US-7: Preserve Durable, Recoverable State

As a user, I want completed tool activity to remain accurate after resume or
interruption.

- Tool calls, arguments, statuses, correlation IDs, and outputs persist in the
  Session.
- Tool execution failures do not abort the Agent loop.
- Interrupted or ambiguously running mutations are not automatically retried after
  recovery.
- Previously persisted Tool Items are not lost while an Assistant Continuation
  streams.
- Priority: must.

## Constraints

- The Agent owns the canonical Session; the UI renders Session snapshots.
- The Provider remains the normalized external-model boundary.
- Tool definitions and schemas must be deterministic because they are in the
  Provider request's cache-sensitive prefix.
- Filesystem effects must receive an explicit root captured at startup; they must
  not read process-global current-directory state during execution.
- Invalid tool arguments must never reach the scheduler or filesystem.
- No recovered mutation may be retried automatically.
- Tool outputs must be native call/output inputs, not flattened assistant prose.

## Context

### Existing Foundation

- `src/provider/types.rs` already defines normalized `ToolCallStarted`, argument
  delta, and argument completion events.
- `src/provider/responses_client.rs` already parses OpenAI and OpenRouter Responses
  function-call events, including duplicate completion shapes.
- `src/agent/types.rs` already has durable Tool Items and an Assistant Turn that
  can await a tool response and continue.
- `src/agent/loop_task.rs` currently ignores every tool-call Provider event.
- `src/agent/projection.rs` currently flattens terminal Tool Items into assistant
  prose instead of emitting native Responses function call and output items.
- `src/ui/realm/projection.rs` already renders read/write/edit Tool Items in Session
  snapshots.
- Session recovery already cancels pending/running Tool Items rather than retrying
  potentially non-idempotent work.
- Startup resolves a current directory and Project root, but neither is passed into
  `MisoAgent` as a stable workspace root.

### Provider Compatibility

The Responses API represents function calls with an output `item_id`, a `call_id`,
a tool name, and JSON arguments. Continuation requires a `function_call` item and
a correlated `function_call_output` using `call_id`. Completion may arrive as both
`response.function_call_arguments.done` and `response.output_item.done`; duplicate
completion must be idempotent.

## Architecture

### Component Structure

```text
Provider stream
    |
    v
Agent Loop ----------------------> Session / Tool Items
    |                                   |
    | completed arguments               | snapshots + checkpoints
    v                                   v
Tool Scheduler                     UI / Session Store
    |
    v
Tool Catalog -> Workspace Resolver -> read | write | edit
```

### Agent Loop

The Agent Loop remains the owner of Session and Assistant Turn lifecycle. It:

- creates a Pending Tool Item on `ToolCallStarted`, retaining Provider item and
  call IDs;
- accumulates argument deltas by Provider item ID;
- treats the first valid argument-completion event as authoritative, validates and
  schedules the call, and ignores matching duplicates;
- fails conflicting duplicates, unknown item IDs, missing starts, malformed JSON,
  and incomplete calls without executing them;
- selects over Agent Commands, Provider Events, and Tool Scheduler Events;
- moves the Assistant Turn to Awaiting Tool Response after a Provider response
  completes with Tool Items;
- starts an Assistant Continuation only when that Provider response is terminal
  and all of its Tool Items are terminal.

### Tool Catalog

The Tool Catalog owns deterministic `read`, `write`, and `edit` definitions. Each
definition has a stable name, description, exact JSON Schema, and decoded argument
type. The same canonical schema is used for Provider advertisement and local runtime
validation. The Scheduler derives each execution effect (`Read` or `Mutation`) from
the validated typed arguments.

No plugin or general registry abstraction is introduced in this slice. Direct name
matching is sufficient for the three built-in tools.

### Tool Scheduler

The Tool Scheduler is runtime-only and independently testable. It receives a
finalized invocation in Provider order and maintains arrival-ordered homogeneous
Execution Phases:

```text
read A -> read B -> write C -> edit D -> read E

[read A || read B] -> [write C || edit D when targets differ] -> [read E]
```

- A compatible call joins the active phase only when no opposite phase is queued
  ahead of it.
- A phase starts eagerly while the Provider may still stream later output.
- Reads in a read phase run concurrently.
- Mutations in a mutation phase run concurrently only for distinct canonical
  targets.
- Each canonical mutation target has one Provider-order lane.
- A successor phase starts immediately after its predecessor drains.
- The Scheduler emits Started and Finished events; sequence numbers preserve
  Provider history order despite concurrent settlement.
- Cancellation cancels queued work and requests cancellation for active work. A
  mutation that has entered its commit section finishes that section.

### Workspace Resolver

The Workspace Resolver owns a Workspace Root (the Git worktree root, or canonical launch directory outside Git). It:

- resolves relative paths from that directory;
- accepts absolute paths only when canonically contained by it;
- canonicalizes existing targets;
- canonicalizes the nearest existing ancestor for prospective targets before
  appending remaining components;
- rejects lexical traversal and canonical symlink escapes before content is read or
  mutated;
- returns a canonical execution path and canonical mutation key.

This confines ordinary model-generated paths, but it is not an OS sandbox. Hard
links and hostile concurrent local filesystem changes remain outside this slice.

### Filesystem Operations

`read` strictly decodes UTF-8 and returns bounded line-numbered text. `write`
creates parents and uses a same-directory temporary file plus rename to create or
replace its target. `edit` reads exact bytes, validates exact-match behavior, and
uses compare-and-write so a source change before commit fails safely. Replacements
preserve existing permissions. Mutations check cancellation before the commit
section and then complete it without interruption.

### Assistant Lifecycle

```text
User Turn
  |
  v
Assistant Turn begins
  Provider call 1 -> tools execute eagerly
  wait for Provider completion and all requested tools
  Provider call 2: Assistant Continuation
  ...
  Provider call N: final response without tools
Assistant Turn finalized
```

- Tool results are recorded immediately but are not submitted while their original
  Provider response still streams.
- When the response and all sibling Tool Items are terminal, Miso automatically
  makes one Provider call containing every call/output pair in Provider order.
- The new Provider call is an Assistant Continuation of the same Assistant Turn;
  it does not create a User Turn.
- A failed tool produces an output for model recovery and counts as terminal.
- If Steering is pending when the tools settle, Miso interrupts the current
  Assistant Turn and submits the Pending User Turn instead of continuing.

### Persistence And Recovery

Eager mutations require durable tool-lifecycle checkpoints:

- Pending is persisted before scheduler admission.
- Running is persisted before filesystem execution.
- Completed or Failed is persisted before Provider continuation.
- Streaming Assistant Turns containing Tool Items are valid only at these explicit
  checkpoints; ordinary text-token deltas remain non-durable.
- Stored Streaming and Awaiting Tool Response turns recover as Interrupted.
- Open Tool Items recover as Cancelled; terminal items remain unchanged.
- Previous durable items remain in resumed continuations rather than being dropped
  with the whole streaming Assistant Turn.

A crash after a filesystem commit but before Completed persistence can leave a
Cancelled Tool Item even though the file changed. Miso documents this ambiguity and
does not retry the mutation.

## API Design

There is no user-facing HTTP API. The contracts are Provider tool definitions,
arguments, execution results, and native Responses inputs.

### Tool Definitions

Definitions are emitted in stable order: `read`, `write`, `edit`. Every parameter
schema has `additionalProperties: false`.

#### `read`

```json
{
  "path": "src/main.rs",
  "offset": 1,
  "limit": 2000
}
```

| Field | Contract |
| --- | --- |
| `path` | Required non-empty string. |
| `offset` | Optional 1-based line number; default `1`. |
| `limit` | Optional positive integer; default and maximum `2000`. |

- Output is capped at 2,000 lines and 50 KiB.
- Lines longer than 2,000 characters are truncated with a marker.
- Truncation identifies the next usable offset.
- Empty files return an explicit empty-file result.
- Directories, invalid UTF-8, and files larger than 10 MiB fail.

#### `write`

```json
{
  "path": "src/generated.rs",
  "content": "pub const VALUE: u32 = 42;\n"
}
```

| Field | Contract |
| --- | --- |
| `path` | Required non-empty string. |
| `content` | Required UTF-8 string, maximum 1 MiB. |

- Missing parent directories are created.
- The target is created or atomically replaced.
- Content is written exactly as supplied.
- Existing replacement-target permissions are preserved.
- Existing in-workspace symlinks remain symlinks; their canonical target is
  replaced.
- Success reports the workspace-relative path, byte count, and whether the file
  was created or replaced.

#### `edit`

```json
{
  "path": "src/main.rs",
  "old_string": "println!(\"hello\");",
  "new_string": "println!(\"hello, world\");",
  "replace_all": false
}
```

| Field | Contract |
| --- | --- |
| `path` | Required non-empty string. |
| `old_string` | Required non-empty UTF-8 string. |
| `new_string` | Required UTF-8 string. |
| `replace_all` | Optional boolean; default `false`. |

- Identical old and new strings are rejected.
- Without `replace_all`, exactly one match is required.
- With `replace_all`, at least one match is required and every non-overlapping
  exact match is replaced.
- Conditional atomic replacement succeeds only when bytes still equal the source
  used to calculate the edit.
- Success reports the workspace-relative path and replacement count.

### Argument Validation

Every completed model argument payload passes three stages before scheduler
admission:

1. Parse JSON.
2. Validate it against the exact compiled JSON Schema advertised for that tool.
3. Deserialize into typed Rust arguments and apply semantic and workspace
   validation.

Schemas compile once at Tool Catalog startup. Schema validation rejects unknown
properties, missing fields, wrong types, and numeric constraints. Semantic
validation enforces byte limits, empty-string restrictions, edit no-op rejection,
and path confinement. Invalid arguments create a Failed Tool Item and never reach
the Scheduler or filesystem.

### Tool Results

Execution uses typed internal results:

```rust
Result<ToolSuccess, ToolFailure>
```

`ToolFailure` categories are stable:

```text
invalid_arguments
unknown_tool
outside_workspace
not_found
not_a_file
invalid_utf8
too_large
no_match
ambiguous_match
stale_file
io
cancelled
```

Provider-facing output is concise text. For example:

```text
Read lines 1-84 from src/main.rs.
```

```text
Error [ambiguous_match]: old_string occurs 3 times in src/main.rs; use replace_all or provide more context.
```

Both success and failure become `function_call_output`. Failure marks the Tool Item
Failed, but does not fail the Agent loop.

### Provider Contract

Provider requests gain deterministic definitions:

```rust
struct ToolDefinition {
    name: String,
    description: String,
    parameters: JsonSchema,
}
```

Provider-facing prompt projection gains native items:

```rust
PromptItem::ToolCall { call_id, name, arguments }
PromptItem::ToolOutput { call_id, output }
```

The Responses adapter serializes these as `function_call` and
`function_call_output` items. Miso does not depend on a Provider stop reason for
continuation; correlated Tool Items determine whether a continuation is required.

### Stream Contract

- `ToolCallStarted` creates one Tool Item.
- Argument deltas append by `provider_item_id`.
- The first argument completion is authoritative and schedules the call after
  validation.
- Matching duplicate completion is ignored.
- Conflicting duplicate completion fails the Tool Item without re-executing it.
- Provider completion fails incomplete calls.
- Continuation waits for Provider completion and terminal settlement of all calls
  from that response.

## Data Model

### Durable Tool Item

```rust
struct ToolItem {
    id: ItemId,
    provider_item_id: Option<String>,
    call_id: Option<String>,
    name: String,
    status: ToolStatus,
    input: String,
    output: Option<String>,
}
```

Provider correlation fields are optional with Serde defaults so existing Session
Records and manually created approval Tool Items remain valid.

Assistant Item order is the canonical Provider call order. Concurrent settlement
updates existing Tool Items in place and never reorders them. A terminal
Provider-created Tool Item projects into ordered `function_call` then
`function_call_output` inputs using its `call_id`.

### Validation Invariants

- Provider item IDs and call IDs are non-empty and unique within an Assistant Turn.
- A Provider-created Tool Item has both correlation IDs or neither.
- Pending and Running items have no output.
- Completed and Failed items have output.
- Only Pending and Running items are open.
- An Assistant Continuation cannot begin while any Tool Item is open.
- At most one Provider call and one active Execution Phase run per Session.
- Same-target mutation lanes execute in Tool Item order.

### Runtime-Only Models

```rust
enum ToolEffect {
    Read,
    Mutation,
}

struct ToolInvocation {
    sequence: usize,
    item_id: ItemId,
    provider_item_id: String,
    call_id: String,
    name: String,
    arguments: ToolArguments,
    target: ResolvedPath,
}

struct ExecutionPhase {
    effect: ToolEffect,
    invocations: Vec<ToolInvocation>,
}
```

Execution Phases, decoded arguments, temporary paths, and Scheduler tasks are not
persisted.

### Workspace State

The Workspace Root (the Git worktree root, or canonical launch directory outside Git) is runtime configuration, not Session data.
A resumed Session executes future tools against the current Miso process's startup
workspace, matching current Provider and Mode runtime-setting behavior.

## Trade-Offs

### Eager Scheduling Versus Waiting For The Complete Response

Tool execution begins as soon as arguments are complete and its phase is active.
This reduces latency by overlapping tool work with Provider streaming, at the cost
of Scheduler, cancellation, checkpointing, and duplicate-call complexity.

### Ordered Phases Versus A Global Reader/Writer Lock

Ordered phases preserve read/mutation barriers while allowing concurrent reads and
distinct-target mutations. A global lock would be simpler but serialize all
mutations, contrary to the required behavior.

### Focused Tools Versus `apply_patch`

Three focused tools have smaller, clearer contracts. `apply_patch` would require a
patch parser, multi-file preflight, and explicit partial-commit behavior, so it is
deferred.

### Runtime JSON Schema Validation Versus Typed Deserialization Only

Runtime validation against the exact advertised schema prevents Provider and local
contracts from drifting. It adds a schema-validation dependency and startup
compilation step, but strengthens the model trust boundary.

### Path Confinement Versus An OS Sandbox

Canonical path checks block ordinary traversal and symlink escapes but do not fully
defend against hard links or hostile concurrent local changes. This slice protects
against unsafe model-generated paths, not a malicious local process.

### Automatic Continuation Versus One Provider Call Per Result

Miso waits for the original Provider response and all sibling tools, then submits
every call/output pair in Provider order through one Assistant Continuation. This
avoids competing continuations and timing-dependent history.

## Known Limitations

- Workspace mutations execute automatically without approval.
- Plan Mode advertises only `read`; Code Mode and custom Modes advertise all three
  tools.
- Only bounded UTF-8 text files are supported.
- Directory listings, binary files, images, and PDFs are unsupported.
- A mutation inside its commit section may finish after cancellation.
- A crash after commit but before persistence can leave a cancelled Tool Item even
  though the file changed.
- `write` intentionally overwrites concurrent changes; `edit` detects stale
  content before commit.
- Tool results wait for the original Provider response and all requested siblings
  before continuation.
- Fuzzy editing, `apply_patch`, undo, formatter, LSP, and file-watcher integration
  are deferred.

## Implementation Notes

- T18 adds a scripted Agent integration test covering read, write, and edit against
  an isolated workspace, durable Tool Items, native continuation inputs, and final
  Assistant Turn completion.
- The README documents the shipped workspace boundary, Mode visibility policy,
  automatic continuation behavior, and operational limitations.

## Plan Revision

### T18A: Clear Tool Feature Lint Debt

**Inputs:** Strict-Clippy output from T18, current internal Tool module exports, and
the existing `MisoAgent` construction boundary.

**Description:** Remove unused internal Tool exports and metadata left by the
completed Tool implementation, and compile test-only write/edit convenience wrappers
only for unit tests. Replace the multi-argument application startup boundary with an
`AppOpts` struct. Do not alter Tool contracts, scheduling, workspace effects, or
application startup behavior.

**Files:** Modify `src/tool/mod.rs`, `src/tool/catalog.rs`, `src/tool/edit.rs`,
`src/tool/write.rs`, `src/app.rs`, and `src/main.rs`. Create no files.

**Validation:** The full test suite passes, formatting is clean, and
`cargo clippy --all-targets --all-features --locked -- -D warnings` reports no
warnings.

T18's scripted Agent test also includes an outside-workspace failure alongside
successful calls and verifies that it remains a native output and does not prevent the
Assistant Continuation. Recovery remains validated at the durable SessionRuntime
boundary, where stored open Tool Items are cancelled without rerunning filesystem
effects.
