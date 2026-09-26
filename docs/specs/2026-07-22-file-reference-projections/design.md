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
- Deduplicate unchanged file snapshots across User Turns in the current
  Session's Prompt Projection, using whole-source SHA-256.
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
- Deduplication of stored snapshots, Provider-requested tools, distinct paths
  or aliases, or content across Sessions.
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

- The UI retains Composer text until the Agent acknowledges the required
  enqueue checkpoint (Pending for new input, Materializing for Ready appends
  containing references).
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
- A later User Turn reads the same path again and stores a fresh snapshot and
  source hash. Prompt Projection omits redundant contents when the latest
  included snapshot for that path has the same hash, read options, and output.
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

- Pending, Materializing, Ready, and Submitting text appears as an uncommitted
  User Block. Only Done User Turns enter Native Scrollback.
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
- Stored bounded File Reference output is capped at 256 KiB per User Turn,
  including snapshots later omitted by Prompt Projection deduplication.
- Existing serialized Sessions must remain readable.
- User-owned reads never preempt running tool work or a mutation commit section.

## Original Implementation Context

These constraints describe the starting point before this feature.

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
Agent -- required enqueue checkpoint --> Session Store
Agent -- SubmissionAccepted(id) --> UI
UI -- clear matching Composer text --> Composer
```

- The Composer cannot submit or edit the retained text again while awaiting its
  local acknowledgment.
- Channel-send failure or correlated `SubmissionFailed` preserves the Composer
  text and unlocks editing. Paste and picker replacement are also blocked while
  acknowledgment is pending.
- File materialization begins only after the required enqueue checkpoint.
- The Composer becomes editable again while materialization and Provider work
  continue.
- `SubmissionId` correlates `Enqueue` with `SubmissionAccepted` or
  `SubmissionFailed`. It is not persisted on the User Turn or User Item and has
  no role after acceptance.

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
    +-- failure or >256 KiB --> atomically remove turn and queue restoration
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
- The aggregate budget counts exact bounded read output bytes after normal
  truncation and before persistence, including snapshots later omitted by
  Prompt Projection deduplication.
- All results attach only after every read and the aggregate budget succeed.
- Before checkpointing an append containing a recognized reference, move the
  open, never-submitted Ready Steering turn to Materializing. Persist the text
  and status together, preserving prior snapshots. Duplicate-only references
  need no new reads and return the turn to Ready.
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
- After an accepted stream errors or ends unexpectedly, cancel only its
  queued and cancellable Provider tools. Preserve user-requested reads and
  their coordinator. Let committing mutations settle, record actual outcomes,
  then mark the previous Assistant Turn Interrupted. Process user-read results
  during this drain and automatically submit the next durably Ready batch.
- Preparation failure uses restoration. If the next request fails before
  acceptance, retain its Ready snapshots without an automatic retry loop.

### Prompt Projection

Each included User Turn projects its original message followed by the native
pairs that remain after deduplication:

```text
user message containing original @paths
read function_call #1
read function_call_output #1
read function_call #2
read function_call_output #2
```

- Ready turns are excluded until selected for a Submitting batch.
- Every selected User Turn retains its own message and the relative order of
  emitted tool pairs.
- A user-owned Tool Item has `provider_item_id = None` because the Provider did
  not originate it.
- It has a non-empty persisted synthetic `call_id` used for native call/output
  correlation.
- Input contains the first user-facing relative path spelling and standard read
  arguments.
- Output is the exact bounded read result.
- Replay never resolves paths or reads files.

### Cross-Turn Snapshot Deduplication

- Hash the complete raw source bytes with the existing `sha2` dependency from
  the same buffer used for bounded read output. Carry the digest through the
  typed scheduler result into optional `ToolItem::source_sha256` metadata.
- Keep the complete bounded snapshot on every owning User Turn. Deduplication
  changes Prompt Projection only; it does not reduce Session Record storage.
- Walk included turns in order, tracking the latest user snapshot for each
  normalized workspace-relative path. Omit its synthetic call/output pair only
  when source hash, read options, and output all match. Keep the original text.
- A changed version replaces the comparison baseline: A → B → A emits all
  three versions. Distinct lexical paths and Sessions never share a baseline.
- Provider-requested tools remain intact. An intervening Provider `write` or
  `edit` invalidates the affected path; an unknown target clears the map.
- Pending, Materializing, unselected Ready, and rejected turns cannot establish
  a baseline. Build the map anew from the history included in each request.
- Legacy snapshots without hashes emit normally. Never infer a whole-source
  hash from bounded output. Replay and retries require no filesystem access.
- Each later turn still reads under existing call, source-size, and output
  limits. A failed read rejects the submission rather than reusing old content.
- The earlier emitted copy still travels in each full-history request. This
  prevents additional copies; it does not remove the original context.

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
- Rejection, cancellation, and activation recovery atomically remove the turn
  and add its Turn ID and ordered text to `Session::pending_restorations`.
  These records are excluded from conversation rendering and Provider prompts.
- Emit the cleaned Session snapshot before a session-scoped ordered restoration
  batch. The UI prepends restored text before the newer draft, deduplicates by
  Session ID and Turn ID, and acknowledges only after insertion. It buffers
  restoration while another submission awaits acceptance.
- Delete restoration records durably only after acknowledgment. Duplicate
  acknowledgments are harmless; delayed acknowledgments update the originating
  Session without activating it. Failed delivery or acknowledgment leaves text
  recoverable on activation.
- After acknowledgment, restored Composer content is an ordinary unsaved draft.
- Preparation and pending submission count as active work for Ctrl-C even after
  a Provider error. An unaccepted User Block closes the stable scrollback prefix
  so later lines cannot become committed ahead of it.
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

AgentEvent::SubmissionFailed {
    submission_id: SubmissionId,
    error: AgentError,
}

AgentEvent::UserTurnsRestored {
    session_id: Uuid,
    turns: Vec<RestoredUserTurn>,
    failures: Vec<FileReferenceFailure>,
}

Command::AcknowledgeRestoration {
    session_id: Uuid,
    turn_ids: Vec<TurnId>,
}
```

- Acceptance means the enqueue checkpoint succeeded, not that the Provider
  accepted the turn. A Ready append with references checkpoints as Materializing.
- `SubmissionId` correlation ends with `SubmissionAccepted` or
  `SubmissionFailed`; accepted submissions may accumulate into one User Turn.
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
    #[serde(default)]
    source_sha256: Option<String>,
}
```

`Session::pending_restorations` is an ordered `Vec<RestoredUserTurn>` with a
serde default of empty. Each record stores a Turn ID and ordered User Item text.
Missing `source_sha256` defaults to `None` for existing records.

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
Record size. Prompt Projection omits unchanged repeated snapshots while keeping
full stored outputs on each turn. The 256 KiB aggregate cap bounds one User Turn
without introducing another configuration setting.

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
- Submission tests prove the Composer clears only after the required enqueue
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
- Crash tests cover append checkpoints before reads and restoration checkpoints
  before delivery and acknowledgment, including closed event channels.
- Deduplication tests cover unchanged, changed, and A → B → A sources, changes
  outside bounded output, aliases, multiple selected turns, legacy hashes,
  Provider mutations, separate Sessions, and filesystem-free replay.
- Provider failure tests cover error and EOF during user reads, cancellable
  tools and committing mutations, and automatic next-turn submission.
- Projection tests verify exact user/call/output ordering, absent user-owned
  provider IDs, stable synthetic call IDs, and filesystem-free replay.
- UI tests verify uncommitted User Blocks, hidden user-owned reads, activity
  state, Submission ID acknowledgment, Turn ID rejection/restoration, and
  lossless draft restoration.
- Live smoke tests against OpenAI and OpenRouter were waived by the user on
  2026-09-25 for completion of this feature. T18 is closed as skipped, not passed;
  live provider acceptance remains unverified. Automated tests verify the shared
  native request shape. Any later backend rejection returns the design for
  review; there is no prose fallback.

## Open Questions

None.
