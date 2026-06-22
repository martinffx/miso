# Steering Turn Model

Status: revised for review

## Problem

The current Agent session model immediately turns every `Command::Enqueue` into its own durable `User Turn`, uses `content` for user-authored input and `items` for assistant-authored output, and tracks future provider work as a queue of pending user-turn identifiers.

That shape fights the steering workflow we want:

- the first user submission should become the active provider input immediately;
- later user submissions during assistant work should accumulate as steering input for the next provider call;
- steering input should live in exactly one durable pending user turn, not a growing queue of independent user turns;
- tool/user-input waits must preserve tool responses in the existing assistant turn before steering takes over;
- the session model should describe turns symmetrically as turns containing items.

## Scope

**In scope:**
- Refactor the Agent-owned session model so turns contain items symmetrically.
- Define `User Item` and `Assistant Item` as first-class durable concepts.
- Replace the pending user-turn queue with a single durable `Pending User Turn`.
- Add explicit user-turn lifecycle statuses.
- Make steering input auto-promote at the first safe boundary.
- Preserve tool/user-input exchanges in the interrupted assistant turn before steering starts the next provider call.
- Update prompt projection and UI/session rendering semantics to match multi-item user turns.
- Hard-break old stored session records if that keeps the PoC refactor simpler.

**Out of scope:**
- Backward-compatible migration for stored session records.
- Provider-side prompt semantics beyond multi-item user-turn projection.
- New product UX for choosing between tool response and steering input.
- Concurrent assistant/provider calls.
- Provider-side tool-call parsing and normalization from model responses.

## Constraints

- The Agent owns the canonical `Session`; the UI renders only a projection of that session.
- The provider seam continues to accept provider-facing prompt turns rather than raw session state.
- Stored sessions must remain free of streaming assistant turns because `SessionRuntime` strips them before persistence and `SessionStore` rejects them on read.
- Steering input becomes durable session content immediately, even if the next provider call has not started yet.
- This is still a PoC-era hard break for stored session records; no migration path is required.

## Research

### Current Session Shape

- `src/agent/types.rs` already uses `Session.turns: Vec<Turn>` with `Turn::User`, `Turn::Assistant`, and `Turn::Summary`.
- `AssistantTurn` is already item-based through `items: Vec<Item>`, but `UserTurn` is still asymmetric and stores `content: Vec<ContentBlock>`.
- `Item` currently has `Response`, `Thinking`, and `Tool`; tool answers currently have no dedicated pause/continuation model and should remain recorded on the matching `Tool Item` rather than as a standalone item.
- Pending steering is still modeled as `pending_user_turn_ids: Vec<TurnId>`, which allows multiple pending user turns.
- There is no explicit `UserTurnStatus`; pending versus submitted state is inferred from `pending_user_turn_ids` plus runtime state.

### Current Agent Loop Behavior

- `Session::enqueue(...)` always creates a new `UserTurn` and appends its id to `pending_user_turn_ids`, regardless of whether the assistant is idle, starting a provider call, or actively streaming.
- `src/agent/loop_task.rs` starts provider work only when there is no active stream, pending ids exist, and no assistant turn is currently streaming.
- The loop starts `provider.stream(...)` before it creates an `AssistantTurn`; the assistant turn is only created once the provider stream future resolves.
- Because of that ordering, the current provider-start gap already exists: commands can arrive after submission has begun but before the first provider event and before any assistant turn exists.
- Enqueue during that startup gap creates another pending user turn but does not restart the already-started provider request.
- Cancel during that startup gap clears pending ids and aborts startup without creating an interrupted assistant turn.
- Once the stream exists, the loop removes the selected pending ids, creates a streaming `AssistantTurn`, and then consumes `ProviderEvent`s.
- `ProviderEvent::Error` after stream creation interrupts the active assistant turn and leaves the consumed user turns out of the pending queue.
- The current loop has no explicit `AwaitingToolResponse` assistant state or assistant-continuation path after a tool answer with no pending steering.

### Current Projection Behavior

- `src/agent/projection.rs` maps each `UserTurn` to one `PromptTurn::User` and each finalized or interrupted `AssistantTurn` to one `PromptTurn::Assistant`.
- Current pending-call projection accepts a selected list of pending turn ids and emits each selected pending user turn as a distinct provider user message.
- `UserTurn::text()` concatenates `ContentBlock`s without inserting separators.
- The OpenAI and OpenRouter provider adapters already consume plain `PromptTurn` text messages, so prompt projection remains the main seam for this refactor.

### Current UI And Persistence Behavior

- `src/ui/realm/projection.rs` renders pending user turns immediately, including after a streaming assistant turn.
- Pending user turns that appear after a streaming assistant tail remain visible but do not become scrollback-committable until the unstable assistant tail stabilizes.
- `SessionRuntime` persists user turns and other durable boundaries immediately, but strips streaming assistant turns before writing session records.
- `SessionStore` validates duplicate or unknown pending user turn ids, but it does not yet validate single-pending-turn or submitting-turn lifecycle rules.

### Implications For This Spec

- The new design needs to replace `pending_user_turn_ids` with one durable pending steering turn rather than layering more runtime rules on top of the queue.
- The acceptance boundary should move from "provider stream future resolved" to "first provider event received" so a `Submitting User Turn` can revert cleanly to `Pending` on pre-first-event failure.
- Tool or assistant input answers need an explicit command/event path; the current `Command` model cannot distinguish a tool response from ordinary steering text.
- The assistant needs an explicit paused state and continuation path so a completed tool answer can resume the same assistant turn without creating a new user turn.
- Resume behavior for a stored `Submitting User Turn` is still unresolved and needs an explicit rule before implementation.

## Resolved Language

- `Turn` contains `Items`.
- `User Turn` contains one or more `User Items`.
- `Assistant Turn` contains one or more `Assistant Items`.
- A `Pending User Turn` is the single durable accumulation point for steering input while assistant work is active.
- A `Submitting User Turn` is in the provider-request acceptance gap before the first provider event.
- A `Done User Turn` has been accepted into provider-facing history.
- `Awaiting Tool Response` is the assistant-turn state used while a tool or user-input request is waiting for a terminal tool result.
- `Assistant Continuation` resumes an `Awaiting Tool Response` assistant turn after the matching tool reaches a terminal state and no pending steering takes over.
- A tool answer completes the `Tool Item` that requested it inside the current `Assistant Turn`, not a new user turn or standalone assistant item.

## Core Rules

### User Turn Creation

- If no assistant work is active, `Command::Enqueue` creates a `Submitting User Turn` directly.
- If assistant work is active, `Command::Enqueue` creates the single `Pending User Turn` or appends a new `User Item` to it.
- There is at most one `Pending User Turn` and at most one `Submitting User Turn` at a time.

### User Turn Statuses

- `Pending`: durable steering input not yet submitted to the provider.
- `Submitting`: provider request has started for this user turn and is waiting for the first provider event.
- `Done`: the provider emitted its first event for this user turn.

If the provider fails before the first response event, the user turn returns from `Submitting` to `Pending`.

### Tool Item Statuses

- `Pending`: the assistant has requested tool or user input but work has not started yet.
- `Running`: the tool call is actively in progress and has not yet reached a safe boundary.
- `Completed`: the tool call finished successfully and any required output or user response was recorded on the tool item.
- `Failed`: the tool call ended in an error.
- `Cancelled`: the tool call was explicitly interrupted before completion.

Only `Completed`, `Failed`, and `Cancelled` are terminal tool states.

### Steering Promotion

The `Pending User Turn` is submitted automatically at the first safe boundary:

- the current assistant turn reaches a terminal status;
- the current assistant turn is canceled;
- a running tool reaches a terminal state and the pending steering turn should take over.

If a `Tool Item` is `Running`, steering input still becomes durable immediately in the single `Pending User Turn`, but that pending turn must not be promoted until the running tool becomes `Completed`, `Failed`, or `Cancelled`.

### Tool/User-Input Waits

- A tool or assistant request pauses the current assistant turn in `Awaiting Tool Response`.
- If the user answers that request, the answer targets the matching `Tool Item` explicitly and completes that tool item rather than creating a separate assistant item.
- Direct `ToolResponse` commands are valid only for `Pending` tool items. `Running` tool items must finish through the tool execution path or cancellation.
- If a `Tool Item` is `Running`, the agent must wait for it to complete or cancel it before pending steering can take over.
- If no `Pending User Turn` exists when the tool reaches a terminal state, the agent starts an `Assistant Continuation` for the same assistant turn.
- If a `Pending User Turn` exists when the tool reaches a terminal state, the assistant turn is then marked interrupted and the pending turn is submitted next.
- If the user cancels while a tool is running, the running tool item is recorded as `Cancelled` before any pending steering promotion occurs.
- The next provider prompt includes the interrupted assistant/tool exchange before the promoted user turn.

### Prompt Projection

- One `User Turn` maps to one provider-facing user prompt turn.
- Multiple `User Items` in a user turn are joined with blank lines in submission order.
- Interrupted assistant turns remain prompt-visible.
- Tool calls and their recorded outputs remain paired in prompt-visible history; tool answers are not flattened into assistant prose.

## Diagrams

### State Model

```mermaid
stateDiagram-v2
    [*] --> Idle

    Idle --> UserSubmitting: Enqueue\ncreate UserTurn(UserItem)\nstatus=Submitting
    UserSubmitting --> AssistantStreaming: first provider event\nUserTurn status=Done
    UserSubmitting --> UserPending: provider fails before first event\nUserTurn status=Pending

    AssistantStreaming --> UserPending: Enqueue while assistant active\ncreate/append Pending UserTurn
    UserPending --> UserPending: more Enqueue\nappend UserItem

    AssistantStreaming --> AwaitingToolResponse: assistant requests tool/user input
    AwaitingToolResponse --> AwaitingToolResponse: tool starts or keeps running

    AwaitingToolResponse --> AwaitingToolResponse: Enqueue while tool active\ncreate/append Pending UserTurn
    AwaitingToolResponse --> AssistantStreaming: tool reaches terminal\nno Pending UserTurn\nAssistant Continuation
    AwaitingToolResponse --> InterruptPrevious: tool reaches terminal\nPending UserTurn exists
    InterruptPrevious --> UserSubmitting: mark AssistantTurn Interrupted\nsubmit Pending UserTurn

    AwaitingToolResponse --> AssistantStreaming: user answers pending tool request\ncomplete matching ToolItem\nno Pending UserTurn\nAssistant Continuation
    AwaitingToolResponse --> InterruptPrevious: user answers pending tool request\ncomplete matching ToolItem\nPending UserTurn exists

    AssistantStreaming --> Idle: assistant terminal\nno Pending UserTurn
    AssistantStreaming --> UserSubmitting: assistant terminal\nsubmit Pending UserTurn

    AssistantStreaming --> Idle: Cancel\nno Pending UserTurn
    AssistantStreaming --> UserSubmitting: Cancel\nmark AssistantTurn Interrupted\nsubmit Pending UserTurn
    AwaitingToolResponse --> Idle: Cancel\nToolItem Cancelled\nno Pending UserTurn
    AwaitingToolResponse --> UserSubmitting: Cancel\nToolItem Cancelled\nmark AssistantTurn Interrupted\nsubmit Pending UserTurn
```

### Steering Sequence

```mermaid
sequenceDiagram
    participant User
    participant UI
    participant Agent
    participant Session
    participant Provider

    User->>UI: submit "message 1"
    UI->>Agent: Command::Enqueue(UserItem("message 1"))
    Agent->>Session: append User Turn(status=Submitting, items=[message 1])
    Agent->>Provider: start provider call with User Turn
    Provider-->>Agent: first provider event
    Agent->>Session: mark User Turn Done
    Agent->>Session: start Assistant Turn(status=Streaming)

    User->>UI: submit "message 2"
    UI->>Agent: Command::Enqueue(UserItem("message 2"))
    Agent->>Session: append Pending User Turn(items=[message 2])

    User->>UI: submit "message 3"
    UI->>Agent: Command::Enqueue(UserItem("message 3"))
    Agent->>Session: append UserItem("message 3") to Pending User Turn

    User->>UI: cancel current action
    UI->>Agent: Command::Cancel
    Agent->>Session: mark Assistant Turn Interrupted
    Agent->>Session: promote Pending User Turn to Submitting
    Agent->>Provider: start provider call with User Turn(items=[message 2, message 3])
```

## Data Model Direction

The session model should move from asymmetric turn storage:

- `UserTurn.content: Vec<ContentBlock>`
- `AssistantTurn.items: Vec<Item>`

to a symmetric turn-item model:

- `UserTurn.items: Vec<UserItem>`
- `AssistantTurn.items: Vec<AssistantItem>`
- `AssistantTurn.status` includes `AwaitingToolResponse` for paused tool waits and `Streaming` for active or immediately resuming provider work.

This is a PoC-era hard break for persisted session records. We will not preserve compatibility with old serialized `UserTurn.content` records.

## Plan Draft

### P1: Domain And Glossary

**T1: Update agent glossary and steering design**
- Inputs: grill session decisions, `src/agent/CONTEXT.md`, this design.
- Description: capture the canonical turn/item language, steering lifecycle, and tool-response semantics in glossary-only form.
- Files: modify `src/agent/CONTEXT.md`, `docs/specs/2026-06-20-steering-turn-model/design.md`.
- Validation: glossary terms align with the resolved model; diagrams match the agreed lifecycle.

### P2: Session Type Refactor

**T2: Replace asymmetric user content with symmetric user items**
- Inputs: existing `src/agent/types.rs`, prompt projection, session validation rules.
- Description: change user-turn storage to item-based structure, add user-turn statuses, and remove the pending-turn queue shape in favor of single pending/submitting turn state.
- Files: modify `src/agent/types.rs`, `src/session_store.rs`, `src/agent/session_runtime.rs`.
- Validation: serialization tests updated to the new shape; old record compatibility intentionally removed.

### P3: Agent Scheduling And Steering

**T3: Implement pending-turn accumulation and promotion**
- Inputs: new session types from T2, current agent loop behavior in `src/agent/loop_task.rs`.
- Description: idle enqueue creates a submitting user turn; active enqueue creates/appends the single pending turn; pre-first-response failures revert submitting to pending; cancel and assistant terminal states auto-promote pending work.
- Files: modify `src/agent/loop_task.rs`, `tests/agent_loop.rs`.
- Validation: tests cover idle enqueue, active enqueue accumulation, cancel promotion, and pre-first-response failure.

**T4: Preserve completed tool history before steering takeover**
- Inputs: existing tool/approval item model, assistant turn lifecycle.
- Description: when the assistant is awaiting tool/user input, a user response completes the matching `Tool Item`; if steering is pending once the tool reaches a terminal state, the assistant turn becomes interrupted and the pending user turn is submitted next. Running tools block steering promotion until they complete or are cancelled.
- Files: modify `src/agent/types.rs`, `src/agent/loop_task.rs`, any tool/approval projection files that own the current request/response representation.
- Validation: tests cover answered tool wait with and without pending steering input, plus cancellation while a tool is running.

### P4: Projection And Rendering

**T5: Project multi-item user turns consistently**
- Inputs: prompt projection rules from this design, existing UI/session projection code.
- Description: one user turn maps to one provider user prompt turn, joining user items with blank lines; stream rendering preserves item boundaries for user-visible history.
- Files: modify `src/agent/projection.rs`, `src/ui/realm/projection.rs`, relevant rendering tests.
- Validation: prompt and UI projection tests cover multi-item user turns and interrupted assistant history.

### P5: Verification

**T6: Run focused quality gates**
- Inputs: completed tasks T1-T5.
- Description: run formatting, checks, and targeted tests for agent/session/projection behavior.
- Files: no new files.
- Validation: `cargo fmt --check`, `cargo check`, focused agent/session tests, full `cargo test` if targeted gates pass.

## Resolved Review Notes

- Tool and user-input answers use explicit command routing rather than inferring intent from free-form steering input.
- Stored `Submitting User Turn`s recover as `Pending` on startup.
- A running tool blocks steering promotion until the tool reaches a terminal state.
- Cancelling a running tool records `ToolItemStatus::Cancelled` before any pending steering promotion occurs.
- Provider-side tool-call parsing remains out of scope for this steering slice.
