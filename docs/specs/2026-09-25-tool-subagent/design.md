# Subagents

## Problem

Miso users need to delegate independent work while continuing their conversation
with the parent agent. They need to inspect each child's progress, answer its
approval requests, stop obsolete work, and retain its results.

The parent should be able to choose a general-purpose agent or a user-defined
specialist without introducing a separate inference engine or tool protocol.

## Scope

In scope:

- Asynchronous child launches and targeted cancellation through registered tools.
- One built-in definition, `general`, and custom Markdown agent definitions.
- Inheritance of parent settings, constrained tool access, and fresh child context.
- Shared tool admission and file-mutation exclusion across root and children.
- Durable child transcripts and Delegated Result delivery to the parent.
- Child navigation, approval routing, and agent mentions alongside file references.

Out of scope:

- Additional built-in specialists, nested delegation, and automatic worktrees.
- Child follow-up assignments, live messaging, and resuming completed children.
- Background shell-task management or a combined shell-and-agent task browser.
- Foreground/background execution flags, wait tools, and polling tools.
- Live definition reload and compatibility with other harnesses' complete schemas.

## User stories

All stories below are required for the first version.

### US-1: Select an agent and inherit settings

As a user, I want a general agent and custom definitions so that delegated work
uses the right instructions and capabilities.

- Built-in `general` inherits the parent's current Provider, model, reasoning
  effort, Mode prompt, tools, and loaded AGENTS instructions at launch.
- Every child starts with its assignment and a fresh conversation. Parent history
  is not copied.
- Custom definitions override selected settings. Omitted settings inherit.
- A custom prompt replaces the parent's Mode prompt and retains applicable loaded
  AGENTS instructions. Its tools cannot exceed the parent's allowed tools.
- Parent Plan Mode restrictions still apply when a custom prompt is selected.
- Children cannot delegate, including through a custom tool allowlist.

### US-2: Launch independent work

As a parent agent, I want to launch children without blocking so that I can work
on other parts of the request.

- A successful launch returns the child ID immediately after registration.
- Four children may run concurrently by default, excluding the root. Additional
  launches fail clearly rather than queueing.
- Root and children share a configurable execution ceiling of 128 tool calls.
  The existing 32-calls-per-turn limit remains separate.
- Same-target file mutations are serialized across agents.
- Every tool call, including launch and stop, uses normal execution admission.
- When the parent has no independent work, it yields to completion notifications.

### US-3: Receive results and stop obsolete work

As a user, I want new parent prompts and child completions to coexist so that
delegation does not lock the conversation.

- A new parent prompt follows normal steering behavior. Existing children retain
  their assignments and keep running unless stopped.
- Natural completion or failure delivers a Delegated Result. An idle parent
  wakes; a busy parent receives the result at its next safe model-call boundary.
- Viewing another agent never pauses, resumes, cancels, or redirects work.
- The parent can stop a child by ID. The UI can stop a child directly.
- Root cancellation stops root work and all its children. Starting, clearing, or
  switching the root Session and exiting also stop outgoing children.
- Cancellation suppresses automatic wake-up. Already-recorded results remain
  available for the next explicit parent prompt.

### US-4: Inspect child work and handle approvals

As a user, I want to navigate child transcripts and their approval requests
without changing which Session owns the conversation.

- `/agents`, or Down from an empty unlocked parent Composer, opens a child picker.
- Up/Down selects a run; Enter opens its full scrollable transcript.
- Left/Right cycles siblings; Esc returns to the parent.
- Child views support inspection and targeted stopping, without a child Composer.
- Completed runs remain inspectable.
- Approval requests identify their agent and appear over the current view.
  Decisions go to that agent, then the previous view is restored.
- Simultaneous approval batches are queued without losing a batch or bypassing
  the existing explicit execute step.

### US-5: Mention agents alongside files

As a user, I want to select an agent with `@` while keeping file references usable.

- Matching agents appear before matching files and have distinct labels.
- An exact known `@name` identifies an agent; `@./name` explicitly identifies a
  colliding file.
- Classification happens before path normalization removes `./`, including for
  typed and pasted submissions.
- Agent references do not trigger file reads. The parent sees the request and
  formulates the delegated assignment; the UI does not launch a child itself.
- Natural requests such as "use reviewer" and "fan out subagents" remain usable.

### US-6: Preserve history without restarting work

As a user, I want child transcripts and outcomes preserved for later inspection.

- Persist committed child history and its final outcome using existing checkpoint
  semantics. Uncommitted streaming fragments need not survive a crash.
- After restart, unfinished children are interrupted and never rerun automatically.
- Child records do not appear as ordinary root Sessions for listing, continue, or
  resume. Legacy root records remain readable.

> **Superseded (2026-09-29):** the record's `delegation` field is now a required `kind` (Root | Delegated), and root records without the `miso-session-v2` `format` marker are no longer readable (not migrated).
- A completed child has one assignment. Further work starts another child.

## Context and research

Miso already has a long-lived agent loop, a registry coupling tool definitions
with implementations, permission gates, scheduler resource keys, and atomic
Session checkpoints. The root UI renders one active Session into native terminal
scrollback. These are the integration points for this feature.

| Concern | Existing solution | Decision | Current requirement |
| --- | --- | --- | --- |
| Model execution | `src/agent/loop_task.rs` | modify | Run the same loop for one child assignment and consume Delegated Results in the parent. |
| Tool contracts and eligibility | `src/tool/protocol.rs`, `src/tool/catalog.rs` | reuse | Register launch and stop through the common interface; constrain child registries. |
| Execution admission | `src/tool/scheduler.rs` | modify | Share capacity and mutation keys between otherwise local schedulers. |
| Agent definitions | Prompt loading and instruction diagnostics in `src/config.rs`, `src/instructions.rs` | new | Load custom definitions independently, with nonfatal per-file diagnostics. |
| Child ownership | Existing Session IDs and command channels | new | Coordinate launches, capacity reservations, cancellation, and result routing for one root. |
| Durable history | `src/agent/types.rs`, `src/agent/session_runtime.rs`, `src/session_store.rs` | modify | Record delegation and input origin, recover interrupted children, and exclude them from root activation. |
| Provider projection | `src/agent/projection.rs` and existing Provider adapters | modify | Project child results as Delegated Result input data while preserving their non-human origin. |
| Provider and credentials | `src/provider/factory.rs`, `src/provider/openai.rs`, `src/auth.rs` | modify | Reuse credentials and Provider instances safely across concurrent calls. |
| Transcript navigation | `src/ui/realm/model.rs`, existing picker, renderer, and terminal | modify | Inspect children without switching the runtime Session or corrupting root scrollback. |
| Approval routing | Existing approval batches and UI overlays | modify | Attribute, queue, and route approvals from multiple agents. |
| Mentions | Composer completion, `src/agent/file_reference.rs`, materialization | modify | Distinguish known agents from files before normalization. |

Reference implementations were researched before choosing the design:

- Local Codex at `d7b07d45517a793acfba4cbf8de697d723cceb46` uses ordinary child
  Sessions, asynchronous agent controls, and thread navigation. Its shell-process
  manager is separate from agent coordination. Its built-in role selection and
  messaging surface are not requirements for Miso.
- Local OpenCode at `5d90f633af29c4690eee91bbd2b1541f8d03367e` provides custom
  agents and parent/child/sibling navigation. Its child transcript navigation is
  the reference for Miso's inspection flow; Miso launches every child asynchronously.
- Local Zerostack at `16fadb3b8f29238a5716eaf937ecf9d41a42f946` uses fresh-context
  parallel delegation with a smaller synchronous tool interface. It does not
  provide the required persistent inspection and independent lifecycle.
- Claude Code's [subagent documentation](https://code.claude.com/docs/en/sub-agents),
  [interactive controls](https://code.claude.com/docs/en/interactive-mode), and
  [tool reference](https://code.claude.com/docs/en/tools-reference) informed custom
  definitions, task inspection, and stopping work by ID. Its built-in agents,
  execution defaults, nesting, and follow-up behavior are not adopted here.

## Architecture

### Domain language

- **Agent Definition:** a startup-loaded name, description, prompt, and optional
  settings overrides. Built-in `general` supplies inheritance defaults.
- **Subagent Run:** one child Session executing one assignment, with an outcome
  and inspectable transcript.
- **Delegating Session:** the root Session that launched the child. Keep the
  existing term **Parent Session** for the compaction relationship.
- **Viewed Agent:** the agent whose transcript the UI currently displays. This
  selection has no execution semantics.

### Root-owned coordinator

Keep the existing architecture and add a coordinator owned by the active root.
It owns child IDs, capacity reservations, runtime tasks, cancellation handles,
and completion routing. Launch and stop tools receive a narrow coordinator handle.

Use existing Tokio channels, `select!`, task management, and cancellation tokens.
Do not add custom OS signal handlers or a separate concurrency abstraction.
Ctrl+C and resize remain within the existing terminal event system.

Each child runs the same agent loop with a fresh Session and exits after its
assignment reaches a terminal outcome. Children receive a registry without
delegation tools. Validate and persist startup state before allowing child model
calls; failed launches release reservations and leave no running orphan.

Definition loading and credential resolution perform IO at the boundaries.
Inheritance and effective tool selection are deterministic settings resolution.
The effective child tools are the intersection of the parent's allowed tools at
launch and any configured child allowlist. Later parent setting changes do not
change an existing child's settings.

### Shared admission

Keep invocation tracking and approval handling in each existing scheduler. Share
the execution-capacity counter and mutation resource keys across root and child
schedulers. Reserve both atomically and release them after execution cleanup.
Approval waits hold no execution slot.

Launch and stop use the same admission path as all other tools. A model-requested
stop may wait when capacity is saturated. UI cancellation uses a direct runtime
command and does not wait for a tool slot. Cancellation drains active operations
and respects existing atomic file-commit boundaries.

### Provider reuse

Share Provider instances and their OAuth state when settings select the same
Provider. Resolve a different configured Provider lazily through existing
credential resolution. Missing or invalid credentials fail the launch; do not
silently fall back to the parent's Provider.

Concurrent OAuth calls must recognize when another call has already refreshed
credentials. A stale request's authentication failure must not trigger redundant
token rotation. Preserve bounded retry behavior.

### UI isolation

Keep viewed-child state separate from the root's active runtime Session. Use a
temporary alternate-screen inspector with the existing transcript renderer and
a scroll position. Preserve the parent's native scrollback, cache its updates
during inspection, and commit accumulated output once on return.

Route and coalesce events by Session identity. Do not feed child snapshots into
the root snapshot path or use runtime Session switching to inspect a child.
Approval overlays retain their owner and the view to restore afterward.

## API design

### Model-facing tools

```text
spawn_agent({ agent?: "general", description, prompt })
  -> { agent_id, agent }

stop_agent({ agent_id })
  -> { agent_id, status }
```

`description` is a short label for the run. `prompt` is its assignment, not a
system-prompt override. The catalog's names and descriptions are advertised with
the launch tool so the parent can choose a definition.

Spawn returns after successful child registration without waiting for its answer.
Unknown definitions, invalid arguments, unavailable credentials, and exhausted
child capacity use the common tool-error path.

Stop accepts IDs belonging to the active root. It requests cancellation and
returns the current status; cleanup may finish later. Stopping an already-terminal
child returns its terminal status. Unknown IDs fail clearly.

Neither tool supports per-call Provider, model, prompt-definition, or tool-policy
overrides. Both are absent from child registries.

### Configuration and definition files

```toml
[agents]
max_concurrent = 4

[tools.limits]
concurrent_tools = 128
```

Both limits must be positive. The child limit excludes the root and is separate
from tool-execution capacity. `tools.limits.calls_per_turn` retains its default 4096.

Load direct Markdown definitions from:

1. `agents/` beside the resolved `miso.toml` configuration file.
2. `.miso/agents/` in the workspace root.

Workspace definitions override personal definitions; either may override built-in
`general`. Definitions load once at startup. Invalid files produce diagnostics and
are skipped, preserving any valid lower-priority definition.

The optional `name` supplies the case-preserving agent identity, with the filename
as fallback. Frontmatter accepts YAML between `---` delimiters:

| Field | Requirement | Meaning |
| --- | --- | --- |
| `name` | Optional | Case-preserving identity; filename fallback. |
| `color` | Optional | Named identity color; stable theme selection when absent. |
| `description` | Required | Advertised purpose of this agent. |
| `provider` | Optional | Existing Miso Provider identifier. |
| `model` | Optional; required when overriding Provider | Child model. |
| `reasoning_effort` | Optional | Existing reasoning-effort setting. |
| `tools` | Optional | Tool allowlist constrained by parent permissions. |

Require a nonempty Markdown prompt body. Omitted settings inherit. Use the
same `serde-saphyr` YAML parser for agent and skill frontmatter, keeping their
schemas separate. Application configuration remains TOML.

### Runtime events

Child snapshots, tool progress, approval batches, and terminal outcomes carry
child identity. Commands originating in a child view carry the target identity.
The runtime validates ownership instead of inferring it from the UI's current view.

Completion and failure are a Delegated Result input to the parent, not edits to the
original launch receipt. Busy-parent delivery waits for the next safe call boundary
and does not interrupt its stream as though a human had submitted steering input.

## Data model and recovery

Reuse the child Session UUID as `agent_id`. Persist delegation metadata linking
the child to its delegating Session, originating launch tool call, selected
definition, task label, and outcome. The child owns its transcript.

Record the delegated assignment and completion input with explicit non-human
provenance. Provider projection may use an available wire message role, but must
label the content as a Delegated Result rather than elevate it to system instructions.
Do not lose its origin in storage or present it as human-authored input.

Completion means execution ended normally, not that the assignment succeeded.
Failed, cancelled, and interrupted outcomes retain any incomplete response and
identify it as incomplete.

Keep the launch tool's terminal receipt unchanged. Natural child completion or
failure produces one durable parent input containing the outcome and final answer;
the detailed transcript remains in the child Session. Use child identity to
deduplicate delivery. Persist the result before waking the parent.

Track pending delivery through the existing first-Provider-event acceptance
boundary. A failure before acceptance retains the input without a tight automatic
retry loop. On recovery, reconcile terminal child records with missing parent
result records; an existing result must not be appended again.

Cancellation suppresses automatic wake-up, including for already-queued results.
Those results remain available for the next explicit parent prompt. Late outcomes
stay attached to their original root and cannot enter a different active Session.

Absent delegation metadata identifies an ordinary root record, preserving legacy
compatibility. (Superseded 2026-09-29: `kind` is required and legacy records are unsupported; see the note under Scope.) Child records are available for inspection but excluded from root
listing and continue/resume activation. Recovery marks unfinished children
interrupted, preserves committed history, and never launches their inference loop.

## Trade-offs

The selected approach adds a root-owned coordinator and reuses the existing loop.
A single rewritten loop coordinating all Sessions and tools would require a
broader runtime change without improving the agreed first-version behavior.

The shared working tree keeps launches inexpensive. Mutation exclusion prevents
overlapping writes, but agents can still make logically conflicting changes.
The parent must coordinate assignments and review combined results.

One admission rule keeps scheduling understandable. Its accepted cost is that
model-requested stopping can wait under saturation; UI cancellation stays direct.
Stopping work does not undo edits already committed to files.

One assignment per child keeps completion and recovery bounded. Further work
requires another run. Shell-task navigation and child messaging remain separate
future decisions, not infrastructure requirements for this feature.

## Validation

Component tests are the default: drive real coordinator, runtime, and UI model
components through commands, events, persistence, and rendered output. Control
external providers and tools, and use a real temporary Session Store. Test pure
projection and state rules in focused unit tests; use one application wiring
integration check rather than repeating component assertions at every layer.
Coordinate tests with Tokio channels or `Notify`; timeouts detect hangs, not
expected ordering. Reuse existing coverage. Perform a brief manual check in the
real application, without a custom terminal or signal-handling harness.

- Immediate parallel launches, fifth-child rejection, startup rollback, and no
  nested delegation or orphaned work after a failed launch.
- Shared capacity at one and 128 slots, cross-agent same-file exclusion, waiting
  cancellation, and approval waits without held execution capacity.
- Inheritance snapshots, custom prompt and settings overrides, constrained tools,
  Plan Mode ceilings, definition precedence, YAML frontmatter, diagnostics,
  and unavailable credentials.
- Completion while the parent is idle or busy, new prompts during child execution,
  no child-result steering interruption, result deduplication, and Provider failure
  before acceptance.
- Targeted stop, root cancellation, outgoing-Session cleanup, shutdown, late-event
  ownership, restart recovery, and compatibility with existing root records.
- Concurrent OAuth authentication failures and bounded refresh/retry behavior.
- Agent/file mention collisions, pasted references, simultaneous attributed
  approvals, sibling navigation, resize handling, and parent scrollback preserved
  without duplicated output.
- After implementation: formatting checks, focused tests, the full test suite,
  and `cargo clippy --all-targets --all-features --locked -- -D warnings`.

## Open questions

None for the approved design. A separate implementation-planning step will break
this design into ordered tasks and concrete file-level validation before coding.

## Approved viewport and YAML follow-up (2026-09-26)

This revision supersedes the original dual-frontmatter and full-result UI behavior.
Agents and skills use `serde-saphyr` for YAML; agent TOML frontmatter is removed.
Their schemas remain separate; application configuration remains TOML. Agent
`name` is optional and authoritative, preserving case, with filename fallback.
Optional `color` accepts red, blue, green, yellow, purple, orange, pink, cyan.
Persist that color with delegation and Delegated Results; old records default
to automatic selection. Automatic colors select a stable pseudo-random theme
palette slot keyed by definition name, stable across launches and restarts.

Foreground means visible in the viewport; all children still run asynchronously.
Show every running child by default below root output and above Composer. Each
block has a pulsing ⏺, padded filled-background name badge, assignment label and
latest three rendered transcript content lines, including tool activity but
excluding the inspector assignment banner. Use existing ticks for a 500 ms pulse,
even while the root is idle. Identity color is consistent in blocks, picker,
inspector and scrollback. Completed dots are solid green; failed dots solid red;
canceled/interrupted dots muted. Terminal outcomes also have a text label.

Space in /agents toggles selected running-child visibility; Enter inspects.
Visibility is local to the active root and changes presentation only. Limit
blocks to half the area above Composer, shrinking tails evenly before omitting
headers and showing +N more agents in existing stable order.

When a durable result reaches the parent, replace its live block with a compact
terminal result: badge, assignment, outcome and up to three final-result lines.
Replace the old full-result UI, retaining full durable/provider/inspector content.
Commit terminal blocks once using existing stable-prefix scrollback, deferring
behind unstable root output. Live tails never commit. Hidden children still
produce terminal blocks. Cache root updates during inspection and commit on
return. Resize, duplicate events, theme changes and recovery must not duplicate
blocks or resurrect terminal children.

Use component tests for definition/catalog loading, parser compatibility, durable
metadata, model events/input/rendering and scrollback boundaries. Reuse Tokio
and existing UI ticks; no custom signals, timers, task frameworks or terminal
test harness. Run formatting, full locked tests, strict Clippy, build and a brief
actual terminal check.
