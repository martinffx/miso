# File Reference Projections

Status: approved

## Problem

File References currently insert visible `@path` text into the Composer, but
Miso sends that text to the Provider without the referenced file contents. A
File Reference and its bounded content snapshot should belong to the same User
Turn so the model receives the selected source without requesting another read.

## Scope

**In scope:**

- Parse submitted `@path` and `@"path with spaces"` File References from typed,
  pasted, and picker-inserted User Items.
- Materialize referenced regular files immediately after enqueue as
  user-requested bounded `read` Tool Items.
- Durably model Pending, Materializing, Ready, Submitting, and Done User Turns.
- Persist File Reference snapshots on their owning User Turn and replay them
  without reopening files.
- Submit all currently Ready User Turns as one ordered Provider request batch.
- Give user-requested reads non-preemptive priority over queued
  Provider-requested tools.
- Reject an accumulated User Turn atomically when materialization fails and
  restore its text without losing a newer Composer draft.

**Out of scope:**

- Directories, line ranges, binary files, images, PDFs, and external-workspace
  paths.
- Rendering automatic File Reference reads as UI tool cards.
- File paths containing literal double quotes or control characters.
- Per-User-Item tool ownership or a unified item stream for all Turns.
- Content hashing or deduplication across User Turns, Assistant Turns, aliases,
  or distinct paths with identical content.
- Compaction implementation.
- A prose fallback for Providers that reject synthetic native tool history.

## User Stories

### US-1: Submit files with an instruction

As a user, I want each valid File Reference in submitted text to include that
file's contents, so the model receives the referenced source automatically.

- The visible user text remains unchanged.
- File reads begin after the submitted text is durably enqueued.
- A Provider never receives a User Turn until its File References are Ready.
- Priority: must.

### US-2: Keep references and contents in one durable Turn

As a user, I want referenced file snapshots stored with my User Turn, so the
Session records the context supplied to the model.

- A User Turn owns its text User Items and completed user-requested read Tool
  Items.
- Resume and later Prompt Projections replay stored outputs without filesystem
  access.
- Priority: must.

### US-3: Preserve submitted text durably

As a user, I do not want submission or materialization failures to lose text.

- The UI retains Composer text until the Agent acknowledges a required Pending
  User Turn checkpoint.
- After acknowledgment, the Composer clears and remains available for a newer
  draft while files materialize.
- A materialization failure removes the rejected User Turn and restores its
  text before any newer Composer draft, separated by a blank line.
- Priority: must.

### US-4: Materialize atomically

As a user, I want failed references to reject the accumulated User Turn, so the
model never receives incomplete context accidentally.

- No partial user-owned Tool Items enter durable history.
- Every recognized File Reference and the aggregate output budget must succeed
  before the turn becomes Ready.
- Failure makes no Provider call for the rejected turn and reports every
  materialization error.
- Priority: must.

### US-5: Preserve deterministic snapshots

As a user, I want predictable context when references repeat or files change.

- The first occurrence of a normalized workspace-relative path wins within one
  User Turn.
- A later User Turn reads the same path again and stores a fresh snapshot.
- Different paths remain distinct even if they resolve to one canonical target
  or contain identical bytes.
- Successful outputs follow first textual-reference order, independent of
  concurrent settlement order.
- Priority: must.

### US-6: Prepare Steering without changing its boundary

As a user, I want Steering File References prepared while current Agent work
continues, without making Steering preemptive.

- Pending Steering begins materialization immediately after enqueue.
- Only Ready Steering can interrupt an Assistant Turn at an existing safe
  boundary.
- Materialization completion is not itself a safe boundary.
- Priority: must.

### US-7: Keep automatic reads visually quiet

As a user, I want the Session UI focused on instructions and responses.

- Pending, Materializing, and Ready text appears as an uncommitted User Block.
- The Activity Row may show `Reading files...` while materialization runs.
- User-owned read Tool Items are durable and model-visible but do not render as
  separate cards.
- Priority: should.

## Constraints

- The Agent owns the canonical Session, workspace root, Tool Scheduler, and
  Provider boundary.
- File Reference metadata is derived from submitted text, not picker state.
- Existing bounded `read` behavior supplies workspace confinement, UTF-8
  decoding, source-size limits, line-numbered output, and output truncation.
- `tools.limits.calls_per_turn` limits unique normalized File Reference paths in
  one User Turn.
- `tools.limits.concurrent_tools` limits concurrent File Reference reads.
- Provider-visible File Reference output is capped at 256 KiB per User Turn.
- Existing serialized Sessions must remain readable.
- User-owned reads never preempt running tool work or a mutation commit section.

## Context

- The File Reference picker is UI-local. Picker-selected, pasted, and typed
  references all become ordinary text at the Agent boundary.
- The UI currently clears the Composer after sending `Command::Enqueue`, before
  the Agent durably accepts the text.
- `UserTurn` currently contains only text User Items. Tool Items currently live
  only in Assistant Turns and their validation assumes Provider ownership.
- Current User Turn states are Pending, Submitting, and Done. Startup-gap
  recovery merges a failed Submitting turn into the single Pending Steering
  turn.
- Prompt Projection and the shared Responses adapter already serialize native
  adjacent `function_call` and `function_call_output` items.
- The Tool Scheduler currently preserves arrival-ordered read and mutation
  phases. User-priority materialization is an intentional exception documented
  in ADR 0001.
- The existing read tool resolves against the canonical startup workspace and
  returns bounded line-numbered UTF-8 text.

## Architecture

### Domain Model

`ToolItem` is durable tool activity owned by the Turn that requested it. File
Reference reads belong to their User Turn; they are not synthetic Assistant
Turns.

```rust
struct UserTurn {
    items: Vec<UserItem>,
    #[serde(default)]
    tool_items: Vec<ToolItem>,
    status: UserTurnStatus,
}

enum UserTurnStatus {
    Pending,
    Materializing,
    Ready,
    Submitting,
    Done,
}
```

- Pending means durably queued Agent-owned input.
- Materializing means File Reference reads are in progress.
- Ready means all required Tool Items and limits succeeded and the complete
  User Turn passed a required persistence checkpoint.
- Submitting means the User Turn is part of an active Provider startup batch
  awaiting its first Provider Event.
- Done means the Provider accepted the User Turn into history.
- Existing Session Records default missing `tool_items` to empty.
- Appendability is runtime state, not another durable User Turn status. The
  Agent may retain one open accumulation Turn ID for a never-submitted Pending,
  Materializing, or Ready turn.
- Selecting a Ready turn for Provider startup permanently closes it to further
  accumulation, including if startup failure returns it to Ready. Existing
  Ready turns are also closed after startup or Session recovery. New input then
  creates or extends a distinct open accumulation turn.

`Item` no longer implies mandatory UI rendering. Each Session Projection
chooses whether and how a durable Item appears.

### Submission Acknowledgment

The UI and Agent use a correlated submission acknowledgment:

```text
Composer -- Enqueue(id, text) --> Agent
Agent -- required Pending checkpoint --> Session Store
Agent -- SubmissionAccepted(id) --> UI
UI -- clear matching Composer text --> Composer
```

- The Composer cannot submit or edit the retained text again while awaiting its
  local acknowledgment.
- Channel-send or persistence failure leaves or restores the Composer text.
- File materialization begins only after the Pending checkpoint.
- The Composer becomes editable again while materialization and Provider work
  continue.
- `SubmissionId` correlates only `Enqueue` with `SubmissionAccepted`. It is not
  persisted on the User Turn or User Item and has no role after acceptance.

### Reference Grammar

The Agent parser recognizes:

```text
reference := boundary ("@" unquoted_path | "@\"" quoted_path "\"")
boundary  := start-of-text | whitespace | "(" | "[" | "{"
```

- Unquoted paths end at whitespace or `,`, `;`, `:`, `!`, `?`, `)`, `]`, or
  `}`.
- Quoted paths end at the next double quote.
- `\@path` remains literal user text because the `@` is not at a boundary.
- Bare `@`, unterminated quoted paths, email-like text, and malformed tokens
  remain ordinary text.
- Paths must be non-empty and workspace-relative; absolute paths and `..`
  components fail materialization.
- Paths containing literal double quotes or control characters are unsupported
  and omitted from picker results.

### Same-Turn Deduplication

- Normalize decoded relative paths lexically by removing `.` components and
  repeated separators while preserving case.
- Reject `..`; do not resolve symlinks for identity.
- The first occurrence of one normalized path supplies the Tool Item and
  snapshot for the entire accumulated User Turn.
- Later User Items appended to the same Steering turn reuse that first snapshot.
- Different lexical paths remain distinct even when canonical resolution finds
  one target.
- Later User Turns and Assistant Turns read independently.

The Tool Item input preserves the first decoded user spelling. Canonical paths
remain runtime-only confinement targets and are not persisted for deduplication
or replay.

### Materialization Pipeline

```text
Pending User Turn
    |
    v required checkpoint and UI acknowledgment
Materializing User Turn
    |
    v parse and resolve unique paths
Priority read batch in Tool Scheduler
    |
    +-- failure or >256 KiB --> remove turn, checkpoint, restore text
    |
    v attach completed Tool Items in textual order
Ready User Turn
```

- Materialization starts immediately, including while a Provider request or
  Assistant Turn is active.
- Runtime scheduler invocations do not become durable Pending or Running
  user-owned Tool Items.
- Reads use `offset = 1` and `limit = 2000`.
- All recognized references are attempted so rejection can report all failures.
- The aggregate budget counts exact provider-visible output bytes after normal
  read truncation and before persistence.
- All results attach only after every read and the aggregate budget succeed.
- An open, never-submitted Ready Steering turn can return to Materializing when
  a later User Item adds a new unique path; text and prior completed snapshots
  stay durable while the new batch runs.
- If any incremental batch fails, the whole accumulated Steering turn is
  rejected and restored.

### User-Priority Scheduling

User-requested File Reference reads share the Tool Scheduler but use a priority
lane:

- They never preempt running calls or mutation commits.
- After active work reaches a scheduler boundary, they leapfrog queued
  Provider-requested calls, including calls admitted earlier.
- File reads within the user batch run concurrently under `concurrent_tools`.
- If materialization fails, the paused Provider queue resumes.
- If materialization succeeds, ordinary Ready-Steering boundary rules decide
  whether queued Provider work continues or is cancelled with the interrupted
  Assistant Turn.
- Repeated Steering can delay queued Provider work by design; explicit user
  direction has priority over speculative model work.

This deliberate exception to global arrival ordering is recorded in ADR 0001.

### Steering And Safe Boundaries

- Multiple User Items entered before Steering submission remain one User Turn.
- Pending and Materializing turns are not actionable Steering.
- Only Ready Steering can interrupt current Assistant work.
- Becoming Ready does not itself interrupt streaming prose.
- Existing assistant-terminal, tool-terminal, and explicit-cancel boundaries
  remain authoritative.
- If a boundary occurs before Steering becomes Ready, current work continues
  and Steering waits for the next boundary.

### Provider Submission Batches

At Provider startup, the Agent selects the ordered set of User Turns that are
currently Ready and transitions that immutable set to Submitting.

```text
Ready A + Ready B
    |
    v one Provider request
Submitting A + Submitting B
    |
    +-- startup failure --> Ready A + Ready B
    |
    v first Provider Event
Done A + Done B + one new Assistant Turn
```

- Materializing turns do not delay or join a batch selected before they become
  Ready.
- Selection closes every chosen User Turn to further accumulation before the
  Provider request begins.
- The Provider submission tracks an ordered list of User Turn IDs.
- On the first Provider Event, every selected turn becomes Done and one
  Assistant Turn begins in response to the batch.
- Startup failure returns every selected turn to Ready without merging Turn
  contents or snapshots. These rolled-back Ready turns remain closed to later
  Enqueue commands.
- A new Enqueue after startup failure immediately re-enables startup for turns
  already Ready and creates or extends a distinct open accumulation turn. The
  new turn joins only a later batch if it is still Materializing.
- If Steering was already Materializing when startup failed, its later Ready
  transition automatically re-enables startup and batches all then-Ready turns.
- A selected batch never changes after Provider startup begins.
- Provider failure after the first event follows existing Assistant Turn error
  recovery and is not a File Reference rejection.

### Prompt Projection

Each User Turn projects as:

```text
user message containing original @paths
read function_call #1
read function_call_output #1
read function_call #2
read function_call_output #2
```

- Ready turns are excluded until selected for a Submitting batch.
- Every selected User Turn retains its own message and ordered tool pairs.
- A user-owned Tool Item has `provider_item_id = None` because the Provider did
  not originate it.
- It has a non-empty persisted synthetic `call_id` used for native call/output
  correlation.
- Input contains the first user-facing relative path spelling and standard read
  arguments.
- Output is the exact bounded read result.
- Replay never resolves paths or reads files.

### Interruption And Recovery

- `Ctrl-C` is global: interrupt active Assistant work, cancel user
  materialization, remove the Materializing turn durably, and restore its text.
- Rejection or cancellation restores accumulated User Item text in original
  order, followed by any newer Composer draft with blank-line separation.
- Session Switch and shutdown cancel runtime reads but preserve a durable
  Materializing turn.
- When that Session next becomes active, Miso removes the Materializing turn
  durably and restores its text for explicit resubmission; it never rereads
  automatically.
- Activation recovery returns the normalized Session and the ordered removed
  User Turns. After checkpointing removal, the Agent emits the cleaned Session
  snapshot before emitting restoration events, so text is never presented as
  both a User Block and Composer content.
- Ready turns retain immutable snapshots through switch, restart, and Provider
  startup failure.

## API Design

There is no external API change. Internal contracts gain correlated submission
acknowledgment and rejection events conceptually equivalent to:

```rust
Command::Enqueue {
    submission_id: SubmissionId,
    message: UserMessage,
}

AgentEvent::SubmissionAccepted {
    submission_id: SubmissionId,
}

AgentEvent::UserTurnRejected {
    turn_id: TurnId,
    items: Vec<String>,
    failures: Vec<FileReferenceFailure>,
}

AgentEvent::UserTurnRestored {
    turn_id: TurnId,
    items: Vec<String>,
}
```

- Acceptance means the Pending User Turn checkpoint succeeded, not that the
  Provider accepted the turn.
- `SubmissionId` correlation ends with `SubmissionAccepted`; accepted
  submissions may later accumulate into one User Turn.
- Rejection and recovery restoration identify the durable accumulated User Turn
  rather than one of its accepted submissions.
- Rejection identifies each original token and a concise existing
  read/workspace or aggregate-limit error.
- Failure events contain no file content.
- Recovery restoration carries no File Reference failure because interruption,
  switch, or shutdown does not imply a read failure.

## Data Model

No generic Tool Item origin field is needed because Turn containment identifies
the requester:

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

Validation depends on ownership:

- User-owned Tool Items are named `read`, Completed, have output and `call_id`,
  and have no `provider_item_id`.
- Assistant-owned Provider calls retain the paired non-empty
  `provider_item_id` and `call_id` invariant.
- User-owned Pending, Running, Failed, or Cancelled Tool Items are invalid.
- A Session may contain an ordered Submitting batch rather than only one
  Submitting User Turn.
- Ready and Submitting tool snapshots are immutable.
- Submission correlation and the open accumulation Turn ID are runtime-only and
  are not added to the serialized User Turn model.

## Trade-offs

### User-Turn Sidecar

A sibling `tool_items` field keeps ownership clear and preserves existing
Session Records. It cannot associate separate snapshots with individual User
Items, so the first normalized path snapshot wins within the accumulated turn.
Per-User-Item ownership is deferred until a concrete use case needs it.

### Immediate Snapshot Timing

Steering reads capture the workspace after already running scheduler work, then
ahead of queued Provider work. They may therefore observe a state before later
model-requested mutations. This is intentional: the snapshot represents the
user's enqueue-time direction, not the eventual safe-boundary filesystem state.

### Strict User Priority

Leapfrogging queued Provider calls can expose an intermediate workspace state
and overrides global arrival ordering. It favors responsive, explicit user
direction over speculative model work. Running mutation safety is never
weakened.

### Stored Snapshots

Persisted outputs make history reproducible and resume-safe but increase Session
Record and Prompt Projection size. The 256 KiB aggregate cap bounds one User
Turn without introducing another configuration setting.

### Completed-Only Tool Persistence

The Materializing User Turn preserves submitted text while tool effects remain
runtime-only. This avoids partial durable output and makes failure rollback
atomic at the User Turn boundary.

### Runtime-Only Accumulation Identity

Keeping appendability outside `UserTurnStatus` avoids another durable lifecycle
state and prevents old Ready turns from being reopened after restart. The Agent
may append to its current never-submitted accumulation turn, including moving an
open Ready turn back to Materializing. Provider selection clears that runtime
identity before startup; rollback restores the selected turn to closed Ready.

### Synthetic Native Tool History

Native call/output pairs preserve tool semantics but rely on supported
Providers accepting client-supplied function-call history. Miso does not flatten
contents into user prose when this contract is unavailable.

## Known Limitations

- The Composer briefly waits for a local Pending checkpoint before clearing.
- A repeated path in later Steering within the same User Turn reuses the first
  snapshot even if the file changed.
- Distinct aliases to one file produce duplicate outputs.
- Automatic read contents are not inspectable in the current UI.
- Files may change between picker selection and scheduler execution.
- A User Turn can add up to 256 KiB of File Reference output before ordinary
  message and native item overhead.
- Literal double-quote and control-character paths cannot be referenced.
- Compaction behavior remains undefined beyond preserving the User Turn as one
  coherent input unit.

## Testing

- Parser tests cover boundaries, opening and closing punctuation, quoted paths,
  escaped literals, malformed input, control characters, and email-like text.
- Picker tests prove unsupported quote/control-character paths are omitted.
- Submission tests prove the Composer clears only after a required Pending
  checkpoint and failures preserve both rejected and newer text.
- State tests cover every User Turn transition, incremental Steering
  materialization, closure after Provider selection and rollback, whole-turn
  rollback, and invalid ownership/status shapes.
- Scheduler tests prove user reads leapfrog queued calls, never preempt active
  work, respect concurrency, and resume the Provider queue after failure.
- Steering tests prove only Ready turns trigger existing safe boundaries.
- Materialization tests cover normalized-path deduplication, first-snapshot
  behavior, deterministic ordering, call/output limits, and the 256 KiB cap.
- Recovery tests cover Ctrl-C, Session Switch, shutdown, restart restoration,
  cleaned-snapshot-before-restoration ordering, immutable Ready snapshots,
  closed recovered Ready turns, and no automatic reread.
- Provider-start tests cover immutable multi-turn batches, first-event
  acceptance, startup rollback, immediate retry of existing Ready turns, and
  automatic retry when in-flight materialization becomes Ready.
- Projection tests verify exact user/call/output ordering, absent user-owned
  provider IDs, stable synthetic call IDs, and filesystem-free replay.
- UI tests verify uncommitted User Blocks, hidden user-owned reads, activity
  state, Submission ID acknowledgment, Turn ID rejection/restoration, and
  lossless draft restoration.
- Live smoke tests against both OpenAI and OpenRouter are required before the
  feature is complete. Either backend rejecting synthetic native tool history
  returns the design for review; there is no prose fallback.

## Open Questions

None.
