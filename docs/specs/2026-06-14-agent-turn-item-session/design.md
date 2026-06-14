# Agent Turn/Item Session Model

Status: draft for review

## Problem

Miso's documented agent language says a `Session` contains ordered `Turn`s, and assistant turns contain durable `Item`s such as response, thinking, and tool items. The current implementation still stores a flat `Vec<Entry>` where each entry combines role, content, and lifecycle status.

That mismatch makes the next agent features harder to design because tool calls, thinking output, summary turns, and durable session records do not have a natural home. The first step is to make the in-memory agent domain match the documented `Turn`/`Item` model while preserving today's text-only behavior.

## Scope

**In scope:**
- Replace `Session.log: Vec<Entry>` with canonical ordered `Session.turns: Vec<Turn>`.
- Replace `queue: Vec<UserMessage>` with a `Pending User Turn Queue` that tracks already-created `UserTurn`s waiting for the next provider call.
- Model `UserTurn`, `AssistantTurn`, and `SummaryTurn` as domain concepts.
- Model assistant durable items, with `ResponseItem` actively used by today's text-only provider path.
- Preserve current queue, streaming, finalization, interruption, provider request, and UI projection behavior.
- Update provider prompt projection to read `Turn`s instead of `Entry`s.
- Update UI rendered-session projection to render user turns and assistant response items.
- Update tests that currently construct or inspect `Entry`.

**Out of scope:**
- Session persistence or a `Session Store`.
- Resume/continue CLI or UX.
- Compaction execution.
- Parent/child session relationships.
- Rich tool execution.
- Provider thinking/tool event handling.
- Rich rendering for thinking/tool items.
- Backward-compatible migration for persisted session data, because there is no persisted session format yet.

## User Stories

**US-1: Preserve current text conversation behavior**
- As a user, I want sending a message and receiving streamed assistant text to work as it does today, so that the domain refactor does not change visible behavior.
- Given the user submits text, when the provider streams text and completes, then the UI renders the same visible session lines as before.
- Priority: must.

**US-2: Preserve cancellation semantics**
- As a user, I want cancelling a streaming response to keep the partial assistant response marked interrupted, so that terminal scrollback and session state remain truthful.
- Given an assistant response is streaming, when the user cancels, then the active assistant turn is marked interrupted and keeps the response text received so far.
- Priority: must.

**US-3: Give future assistant artifacts a durable home**
- As a developer, I want assistant turns to contain durable items, so that future thinking and tool events do not require another flat-log refactor.
- Given the agent receives provider output, when it mutates session state, then assistant-authored durable content belongs inside an `AssistantTurn.items` collection.
- Priority: must.

**US-4: Keep provider mapping explicit**
- As a developer, I want provider requests built from a provider-facing prompt projection, so that provider adapters do not depend on UI rendering or raw session storage details.
- Given a session contains finalized/interrupted turns, when the provider request is built, then user turns and assistant response items are converted into provider messages and streaming assistant turns are excluded.
- Priority: must.

## Constraints

- The Agent owns the canonical `Session`.
- The UI renders a `Session Projection`; it must not own conversation history.
- Provider adapters should consume provider-facing projection types, not UI rendered lines.
- Current runtime behavior remains text-only.
- The active provider call still receives one session id and one ordered prompt history.
- Submitted user content becomes canonical session content immediately, even before the next provider call starts.
- Streaming assistant text remains mutable until finalized or interrupted.
- Interrupted assistant responses remain part of the session.
- Rendered-line stability remains a contiguous-prefix rule: lines after an unstable assistant tail may render live but do not commit to native scrollback early.
- No persistence migration is required because sessions are not durable yet.

## Context

Current agent files:

- `src/agent/types.rs` defines `Entry`, `Role`, `EntryContent`, `EntryStatus`, `UserMessage`, `CallSettings`, and `Session`.
- `src/agent/loop_task.rs` owns one in-memory `Session`, drains queued user messages into `Session.log`, appends a streaming assistant entry, mutates it from `ProviderEvent::TextDelta`, and marks it finalized or interrupted.
- `src/agent/protocol.rs` emits `AgentEvent::SessionSnapshot(Session)`.

Current downstream dependencies:

- `src/provider/trait_def.rs` accepts `log: &[Entry]`.
- `src/provider/openai.rs` and `src/provider/openrouter.rs` filter out streaming entries and map finalized/interrupted user and assistant entries to provider wire messages.
- `src/ui/realm/projection.rs` renders `Session.log` into stable and unstable rendered session lines.
- `src/ui/realm/model.rs` derives `TurnSummary` from `Session.is_in_flight()` and the last entry's `EntryStatus`.
- `tests/agent_loop.rs` asserts log length, entry status, and assistant text directly.

Current domain mismatch:

- `Entry` is acting as both product-level turn and assistant item.
- `Role::Tool` exists but tool behavior is not wired.
- There is no place to represent multiple assistant artifacts within a single assistant turn.
- The documented `Summary Turn` exists only in language, not in the domain model.
- Submitted-but-not-yet-processed user input lives in `queue: Vec<UserMessage>` instead of as canonical session turns, which conflicts with the documented session language.

## Architecture

Use Approach B: introduce a real `Turn`/`Item` domain while keeping the active behavior text-only.

The functional core is `src/agent/types.rs`. It owns domain state and pure mutation helpers.

The effectful edge is `src/agent/loop_task.rs` and provider adapters. The loop mutates the session in response to commands and provider events. Provider adapters convert the session into provider wire requests.

The UI projection remains a projection. It reads the agent-owned session and derives rendered session lines.

## Domain Model

```rust
pub struct Session {
    pub id: Uuid,
    pub turns: Vec<Turn>,
    pub pending_user_turn_ids: Vec<TurnId>,
    pub settings: CallSettings,
}

pub enum Turn {
    User(UserTurn),
    Assistant(AssistantTurn),
    Summary(SummaryTurn),
}

pub struct UserTurn {
    pub id: TurnId,
    pub content: Vec<ContentBlock>,
}

pub struct AssistantTurn {
    pub id: TurnId,
    pub items: Vec<Item>,
    pub status: TurnStatus,
}

pub struct SummaryTurn {
    pub id: TurnId,
    pub summary: String,
}

pub enum Item {
    Response(ResponseItem),
    Thinking(ThinkingItem),
    Tool(ToolItem),
}

pub enum ContentBlock {
    Text { text: String },
}

pub struct ResponseItem {
    pub id: ItemId,
    pub text: String,
}

pub struct ThinkingItem {
    pub id: ItemId,
    pub text: String,
}

pub struct ToolItem {
    pub id: ItemId,
    pub name: String,
    pub status: ToolItemStatus,
    pub input: String,
    pub output: Option<String>,
}

pub enum TurnStatus {
    Streaming,
    Finalized,
    Interrupted,
}
```

Active v1 behavior uses:

- `Turn::User`
- `Turn::Assistant`
- `Item::Response`
- `ContentBlock::Text`
- `TurnStatus::Streaming`
- `TurnStatus::Finalized`
- `TurnStatus::Interrupted`

`Turn::Summary`, `Item::Thinking`, and `Item::Tool` are domain placeholders only. The agent loop does not produce them in this slice.

In this slice:

- submitted user input becomes a `UserTurn` immediately;
- the `Pending User Turn Queue` stores ids of `UserTurn`s that have not yet been included in a provider call;
- an `AssistantTurn` may contain multiple `ResponseItem`s;
- provider and UI projection concatenate `ResponseItem.text` in item order with no implicit separator;
- `SummaryTurn` is reserved only and has no runtime producers;
- `ThinkingItem` and `ToolItem` exist in the type system but are not produced by the loop, providers, or tests for this slice.

## Domain Operations

`Session` should expose a small interface that hides mutation details:

```rust
impl Session {
    pub fn enqueue(&mut self, message: UserMessage) -> TurnId;
    pub fn take_pending_user_turns_for_call(&mut self) -> Vec<TurnId>;
    pub fn start_assistant_turn(&mut self);
    pub fn append_response_text(&mut self, delta: &str);
    pub fn finalize_assistant_turn(&mut self);
    pub fn interrupt_assistant_turn(&mut self);
    pub fn is_in_flight(&self) -> bool;
    pub fn last_turn_interrupted(&self) -> bool;
}
```

Operational rules:

- `enqueue(...)` creates a `UserTurn` immediately, appends it to `Session.turns`, and adds its id to `pending_user_turn_ids`.
- `take_pending_user_turns_for_call()` returns pending ids in order and clears them when the provider call starts.
- If a provider call later errors, the user turns remain in session history; only the assistant turn becomes interrupted.

These operations replace direct mutation of `Session.log`, `queue`, and `Entry`.

## Provider Projection

Provider adapters should not consume raw UI projection or rendered lines.

Introduce a provider-facing prompt projection, either in `src/agent/types.rs` or a focused `src/agent/projection.rs`:

```rust
pub enum PromptTurn {
    User { content: String },
    Assistant { content: String },
}

pub fn prompt_turns_for_pending_call(session: &Session, pending_turn_ids: &[TurnId]) -> Vec<PromptTurn>;
```

Projection rules:

- Include already-processed `UserTurn`s as user content.
- Include finalized and interrupted `AssistantTurn` response text as assistant content.
- Exclude streaming assistant turns.
- Include pending `UserTurn`s selected for the next provider call as distinct user messages in submission order.
- Do not merge multiple pending `UserTurn`s into one provider message.
- Exclude `SummaryTurn` for now unless a later compaction spec defines provider placement.
- Exclude `ThinkingItem` and `ToolItem` for now.
- Concatenate multiple `ResponseItem.text` values in item order with no implicit separator.
- Preserve ordering.

Then update `Provider::stream` to receive `&[PromptTurn]`.

Preferred seam:

```rust
fn stream(
    &self,
    session_id: Uuid,
    prompt: &[PromptTurn],
    settings: &CallSettings,
) -> impl Future<Output = Pin<Box<dyn Stream<Item = ProviderEvent> + Send>>> + Send;
```

This is deeper than passing `&Session` because providers only need provider-facing prompt history, not queue, UI status, or future persistence metadata.

## UI Projection

Update `src/ui/realm/projection.rs` to render from `Session.turns`.

Rendering rules:

- `UserTurn` renders as stable lines.
- `AssistantTurn` renders response item text.
- Finalized and interrupted assistant turns are stable.
- Streaming assistant turns mark complete newline-terminated response lines as stable and the trailing partial line as unstable.
- Pending `UserTurn`s render immediately even before the next provider call starts.
- If pending `UserTurn`s exist after a streaming `AssistantTurn`, later assistant deltas continue to extend that assistant turn above the pending user turns.
- Pending `UserTurn`s after a streaming assistant tail are visible but not commit-eligible until the earlier unstable assistant output becomes stable.
- Multiple `ResponseItem.text` values concatenate in item order with no implicit separator before line splitting.
- `SummaryTurn` is not produced or consumed in normal runtime paths in this slice.
- `ThinkingItem` and `ToolItem` are unsupported placeholders in this slice and should not be rendered by normal runtime projection.

The visible output for existing text conversations should remain unchanged.

## Agent Loop

Update `src/agent/loop_task.rs` to use session operations:

- Idle enqueue calls `session.enqueue`.
- Starting a provider call takes the current `pending_user_turn_ids` batch in order and clears it at call start.
- Starting provider work calls `session.start_assistant_turn`.
- Text deltas call `session.append_response_text`.
- Done calls `session.finalize_assistant_turn`.
- Cancel, provider error, and abnormal stream end call `session.interrupt_assistant_turn`.

The loop should no longer construct `Entry` or directly set status fields.

This slice should avoid introducing a new top-level runtime term such as `Agent Cycle`; the code and spec can describe this simply as a provider call boundary.

## API Design

External agent protocol remains unchanged:

```rust
pub enum Command {
    Enqueue(UserMessage),
    Cancel,
}

pub enum AgentEvent {
    SessionSnapshot(Session),
    Error(AgentError),
}
```

Provider trait changes internally:

```rust
pub trait Provider {
    fn stream(
        &self,
        session_id: Uuid,
        prompt: &[PromptTurn],
        settings: &CallSettings,
    ) -> impl Future<Output = Pin<Box<dyn Stream<Item = ProviderEvent> + Send>>> + Send;
}
```

No CLI or UI command API changes.

## Data Model

No persisted data model changes.

Runtime data changes:

- `Session.log` is replaced by `Session.turns`.
- `queue: Vec<UserMessage>` is replaced by `pending_user_turn_ids: Vec<TurnId>`.
- `Entry`, `EntryContent`, `EntryStatus`, and `Role` are removed immediately.
- No compatibility alias or dual model is introduced.
- `UserTurn.content` becomes `Vec<ContentBlock>` and uses `ContentBlock::Text` in this slice.
- `TurnStatus` owns assistant turn lifecycle.
- `ResponseItem.text` owns text currently stored in `EntryContent::Text`.

## Trade-offs

Approach B fixes the documented domain mismatch without building speculative feature behavior.

It costs more than a shallow rename because provider adapters, UI projection, and tests must move off `Entry`. That cost is useful because those are real seams where the old model leaked.

The design intentionally does not implement full thinking/tool semantics. Adding variants now gives future data a home, but the agent loop only produces response items until provider/tool events exist.

The provider trait should consume prompt projection rather than raw session data. This prevents provider adapters from learning future session internals such as parent sessions, persistence metadata, or UI-only projection concerns.

Making submitted user content canonical immediately aligns the session model with the glossary and the UI: once the user sends text, it is part of the session. The separate `Pending User Turn Queue` keeps provider-processing state without forcing a second non-canonical user-input store.

Allowing multiple `ResponseItem`s inside one `AssistantTurn` preserves room for future assistant artifact boundaries while keeping provider and UI projection deterministic through ordered concatenation without implicit separators.

Deleting `Entry` immediately keeps the refactor honest. Any code still depending on the old shape must move directly to `Turn`, `UserTurn`, `AssistantTurn`, `Item`, `ResponseItem`, and `TurnStatus` instead of extending the lifetime of the old model.

## Testing Strategy

Unit test `src/agent/types.rs`:

- `Session::enqueue` creates a `UserTurn` immediately and appends its id to `pending_user_turn_ids`.
- `take_pending_user_turns_for_call` returns pending ids in order and clears them.
- `Session::start_assistant_turn` appends a streaming assistant turn with one empty response item.
- `Session::append_response_text` grows the active response item.
- `Session::finalize_assistant_turn` marks the active assistant turn finalized.
- `Session::interrupt_assistant_turn` marks the active assistant turn interrupted and keeps partial text.
- `Session::is_in_flight` follows assistant turn status.

Unit test provider projection:

- User turns become user prompt turns with text block flattening.
- Finalized assistant response items become assistant prompt turns.
- Interrupted assistant response items become assistant prompt turns.
- Streaming assistant turns are excluded.
- Multiple pending user turns are projected as distinct user messages in order.
- Multiple response items are concatenated in order with no implicit separator.
- Thinking/tool/summary data is not accidentally sent to providers.

Update provider tests:

- OpenAI request builder converts `PromptTurn` instead of `Entry`.
- OpenRouter request builder converts `PromptTurn` instead of `Entry`.
- Existing model/reasoning config tests remain intact.

Update UI projection tests:

- Finalized user and assistant turns render as stable lines.
- Streaming assistant trailing partial line remains unstable.
- Interrupted assistant turns are stable.
- Pending user turns render immediately.
- Pending user turns after a streaming assistant tail remain visible but uncommitted.
- Later deltas on a streaming assistant turn render above later pending user turns.
- Multiple response items concatenate without implicit separators.
- Sanitization remains at the rendered-line boundary.
- Commit planning behavior remains unchanged.

Update agent loop integration tests:

- Plain text turn completes with two turns: user and assistant.
- Submitting while streaming creates pending user turns immediately.
- Cancel mid-stream keeps assistant response text and marks assistant turn interrupted.
- Pending user turn ids are cleared when the next provider call starts.
- Multiple pending user turns are sent in one provider call as distinct user messages in order.
- Provider errors still interrupt the active assistant turn.
- The same session id is reused across turns.

## Open Questions

None blocking.
