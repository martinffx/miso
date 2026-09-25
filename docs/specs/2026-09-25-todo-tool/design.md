# Todo Tool

## Problem

Miso needs an Agent-maintained checklist that lets users follow multi-step work
and return to its current state when resuming a Session. Today, Miso has durable
tool history but no dedicated checklist or current-progress display.

## Scope

- **In scope:** one whole-list replacement tool; ordered items with content and
  status; explicit Session state; resume and Session switching; authoritative
  Provider context; compact, expandable terminal presentation.
- **Out of scope:** direct user editing, priorities, task IDs, dependencies,
  ownership, cross-Session sharing, and transfer into compacted child Sessions.

## User Stories

### US-1: Track work

As an Agent, I want to create, replace, and clear a Session checklist so that the
user can follow my progress.

- A successful update replaces the entire ordered list.
- Failed, cancelled, and interrupted calls preserve the previous list.
- An empty list clears the checklist.
- Items use exactly `todo`, `in_progress`, and `done` statuses.

Priority: must.

### US-2: See progress

As a user, I want a compact progress display that I can expand without losing my
draft.

- A nonempty list shows completed/total and the active item above the Composer.
- Ctrl+T expands or collapses the checklist without changing the Composer draft.
- The expanded display is read-only and scrollable.

Priority: must.

### US-3: Resume work

As a user, I want to return to the saved checklist when continuing or resuming a
Session.

- Continue and resume restore the saved checklist.
- A new Session starts empty.
- Switching Sessions displays only the selected Session's checklist.

Priority: must.

### US-4: Revise through conversation

As a user, I want to ask the Agent to revise or clear the checklist.

- The Agent makes changes through the tool.
- The checklist UI does not directly edit, complete, or remove items.

Priority: must.

## Constraints

- The Agent owns mutable Session state. Tools do not receive mutable Session access.
- Use the existing Tool Registry, execution gate, result envelope, Session Store,
  and Session snapshots.
- The tool is available in every Mode, including Plan Mode, without interactive
  approval.
- Existing tool argument-size limits apply.
- Preserve the Composer draft and existing approval behavior.
- No new dependencies or general-purpose task-management framework are needed.

## Context and Research

Miso's `Tool` interface couples a definition with async execution. Registry
validation checks arguments before execution, and implementations await the
execution gate before performing their action. The Agent owns settlement,
persistence, and Provider continuation. Structured Tool results already persist
inside Session records, and the UI receives ordinary Session snapshots.

The current viewport has separate Stream, Activity, Composer, and Status areas.
Ctrl+T has no explicit binding in the inspected Composer implementation.

| Concern | Existing solution | Decision | Current requirement |
|---------|-------------------|----------|---------------------|
| Execution and validation | `src/tool/catalog.rs`, `src/tool/protocol.rs`, and `src/tool/context.rs` | reuse | Run through the existing tool contract |
| Current checklist and persistence | Agent-owned Session in `src/agent/types.rs`, settlement in `src/agent/loop_task.rs`, and Session Store integration in `src/agent/session_runtime.rs` | modify | Save checklist and successful result together |
| Checklist contract | No existing todo implementation | new | Represent ordered content/status items and whole-list replacement |
| Provider context | `src/agent/projection.rs` and `src/provider/responses_client.rs` | modify | Supply authoritative current checklist state |
| UI updates | Existing Session snapshots and UI event handling | reuse | Keep the display synchronized with the active Session |
| Display and controls | `src/ui/realm/model.rs` and Composer keyboard handling | modify | Add compact and expanded checklist views |

### Reference Implementations

Read-only research inspected these local checkouts:

| Project | Revision | Relevant source | Observed behavior |
|---------|----------|-----------------|-------------------|
| Codex | `d7b07d45517a793acfba4cbf8de697d723cceb46` | `codex-rs/core/src/tools/handlers/plan.rs`, `plan_spec.rs`, and `codex-rs/protocol/src/plan_tool.rs` | Full-list `update_plan`; emits a plan event without maintaining a dedicated checklist store |
| OpenCode | `5d90f633af29c4690eee91bbd2b1541f8d03367e` | `packages/opencode/src/tool/todo.ts` and `packages/opencode/src/session/todo.ts` | Full-list replacement with durable per-session storage and restored UI state |
| Zerostack | `16fadb3b8f29238a5716eaf937ecf9d41a42f946` | `src/agent/tools/todo.rs` and `src/ui/event_handler.rs` | Full-list replacement backed by process-global memory; live checklist is not restored on restart |

Claude Code's official documentation distinguishes legacy `TodoWrite` from the
individual Task tools. The latter introduce IDs, dependencies, ownership, and
persistence beyond this feature's scope. References reviewed on 2026-09-25:

- [Track todos](https://code.claude.com/docs/en/agent-sdk/todo-tracking)
- [Task list display and persistence](https://code.claude.com/docs/en/interactive-mode#task-list)
- [Task tool interfaces](https://code.claude.com/docs/en/agent-sdk/typescript#taskcreate)

The useful common pattern is whole-list replacement. Miso will validate its
status enum and active-item limit rather than rely solely on tool instructions.

## Architecture

### Tool and Session Ownership

Implement the normal `Tool` interface. The todo tool validates arguments, awaits
the existing execution gate, and returns structured output. It does not mutate
the Session directly.

The Session owns an explicit current checklist alongside ordinary Tool history.
At successful todo settlement, the Agent validates the returned snapshot and
applies it together with the terminal Tool result to a candidate Session. Persist
the candidate before publishing it or continuing the Provider loop. Persistence
failure preserves the prior checklist and stops continuation through the existing
error path. Duplicate completion events cannot apply an update twice.

Updates commit serially in the Agent. The latest successful commit wins, including
when calls finish out of order. Recovery retains the stored checklist and never
re-executes unfinished calls. Keep todo-specific decoding and update logic
together; retain the existing shared Tool interface.

### Provider Context

Extend prompt projection with runtime context containing the current checklist.
The shared request builder includes a clearly labelled JSON snapshot separately
from stable Mode and Instruction File context. Include empty state too, so
clearing cannot leave historical lists appearing current.

This context is generated for each request and creates no durable Turn. Ordinary
tool history remains intact. The current snapshot is authoritative if call order
in history differs from update commit order.

### UI

Read current state from ordinary Session snapshots.

- Collapsed: `Todos 1/3 · Implement the change`.
- Without an active item, preview the first `todo`.
- All done: `Todos 3/3 · Done`, retained until replacement or clearing.
- Empty lists occupy no space.
- Ctrl+T expands a read-only list above the Composer and gives it navigation focus.
- Expanded content wraps and scrolls within six content rows, shrinking to
  available space while preserving the Composer and existing status surfaces.
- Up/Down and Page Up/Page Down scroll. Ctrl+T or Esc collapses the list and
  restores Composer focus without changing its draft.
- Expansion starts collapsed on resume or Session switch. Approval screens take
  precedence.
- Reuse terminal-text sanitization and Theme styles. Tool history shows concise
  update summaries rather than duplicating the live checklist.

Expansion and scroll position are local UI state, not durable checklist data.

## API Design

Expose one tool named `todo`:

```json
{
  "todos": [
    {"content": "Inspect the existing code", "status": "done"},
    {"content": "Implement the change", "status": "in_progress"},
    {"content": "Run checks", "status": "todo"}
  ]
}
```

- Every call replaces the complete list. Array order is display order.
- `todos: []` clears the list.
- Both item fields are required. Reject unknown fields, whitespace-only content,
  invalid statuses, and more than one `in_progress` item.
- Statuses are exactly `todo`, `in_progress`, and `done`.
- Reordering, removing, and reopening items are allowed through replacement.
- Invalid arguments return `invalid_arguments` and preserve the checklist.
- Successful `ToolOutput.data` contains the accepted `{ "todos": [...] }`
  snapshot, with a concise acknowledgement in `text`.
- Other outcomes use the existing common Tool result envelope.

Tool guidance recommends meaningful multi-step work, timely status updates,
marking work done only when complete, and awaiting one update before submitting
another. No separate read tool is needed because Provider context includes the
current list.

## Data Model

Add a serialized `Session.todos: Vec<TodoItem>` with a default empty value.
`TodoItem` contains owned `content` and a typed status enum serialized as `todo`,
`in_progress`, or `done`.

Older records missing the field load with an empty checklist; no migration is
required. Malformed present checklist data fails validation. The same item and
list validation rules apply to accepted tool results and stored current state.

The Session field is the source of current state. Historical Tool results retain
their individual accepted snapshots. Loading a Session uses the stored current
field rather than reconstructing it by replaying tool calls.

## Trade-offs

- Deriving the checklist from successful historical results would avoid a new
  Session field. Explicit current state was selected for direct access and
  restoration.
- The field duplicates checklist data retained in tool history. Atomic settlement
  keeps the current state and successful result consistent.
- Full replacement keeps the contract small but provides no merging between
  concurrent writers. The last successful commit wins.
- Runtime projection repeats current state in Provider requests so the Agent and
  user share an authoritative view after resume or out-of-order completion.
- Whole-list updates omit IDs, priorities, and task relationships. Those require
  separate user stories before expanding the model.
- The checklist belongs to one Session. Sharing and transfer to a future compacted
  child Session remain separate work.

## Validation

Test:

- Valid replacement, clearing, reordering, reopening, and every invalid-input rule.
- Successful atomic persistence, write failure, cancellation, interruption, and
  duplicate completion.
- Concurrent completions: last successful commit wins.
- Resume, Session isolation, switching, and older records without `todos`.
- Invalid stored checklist data fails validation.
- Provider context matches current state, including after clearing.
- Compact previews, completed state, expansion, scrolling, wrapping, draft
  preservation, small terminals, and approval precedence.
- Advertisement and execution in every Mode.

Run the repository's Rust tests, formatting check, and strict Clippy checks during
implementation. No implementation tests were run during design work.

## Open Questions

None remaining for this design.
