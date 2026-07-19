# Provider Responses Reasoning And Tool Events

Status: approved

## Problem

Miso's provider layer currently normalizes Responses streams into text-only events. That prevents the Agent from seeing provider reasoning and function-call activity, even though the Session domain already has `ThinkingItem` and `ToolItem` concepts waiting for future use.

The immediate problem is provider-boundary correctness: `src/provider/` should parse and emit normalized reasoning/tool-call events instead of silently ignoring those Responses wire events.

## Scope

**In scope:**
- Extend `ProviderEvent` in `src/provider/types.rs` with normalized reasoning and function-call lifecycle variants.
- Parse OpenAI Responses and OpenRouter Responses streaming events in `src/provider/responses_client.rs`.
- Preserve existing text, done, error, non-success, and SSE behavior.
- Add provider-layer unit tests for reasoning deltas, function-call creation, argument deltas, argument completion, and ignored unknown events.
- Keep events provider-neutral and Agent-ready.

**Out of scope:**
- Agent loop handling for new events.
- Persisting `ThinkingItem` or `ToolItem`.
- Tool execution.
- Tool registry or tool schemas.
- Sending `tools` or `tool_choice` in provider requests.
- Prompt projection changes for `function_call` / `function_call_output`.
- UI rendering changes.

## User Stories

**US-1: Preserve existing text streaming**
- As a Miso user, I want text streaming to continue working exactly as before.
- Given a Responses stream emits text deltas and completion, when the provider parses it, then it emits the same `TextDelta` and `Done` events as today.
- Priority: must.

**US-2: Surface reasoning activity**
- As an Agent implementer, I want provider reasoning output normalized into events, so that future Agent work can update `ThinkingItem`s without parsing provider JSON.
- Given a Responses stream emits raw reasoning deltas, visible reasoning summary deltas, or final reasoning summaries, when the provider parses it, then it emits normalized reasoning events.
- Priority: must.

**US-3: Surface tool-call activity**
- As an Agent implementer, I want provider function-call activity normalized into events, so that future Agent work can create and update `ToolItem`s.
- Given a Responses stream emits function-call item creation and argument deltas/completion, when the provider parses it, then it emits normalized tool-call events carrying the item id, call id where available, function name, and arguments.
- Priority: must.

**US-4: Keep provider-neutral boundary**
- As a maintainer, I want OpenAI and OpenRouter event differences handled inside `src/provider/`, so that the Agent sees one normalized event vocabulary.
- Given either supported provider emits semantically equivalent Responses events, when the stream is parsed, then the resulting `ProviderEvent`s use the same variants.
- Priority: must.

## Constraints

- Limit changes to `src/provider/`.
- `Provider` remains the seam consumed by the Agent.
- `ProviderEvent` remains the only provider stream output type.
- No tool execution or tool policy belongs in this slice.
- Existing event shapes retain their tolerant parsing behavior. Unknown event types and unsupported item types remain ignored; malformed newly supported reasoning and function-call event shapes return `ProviderError::Parse`.
- Existing terminal behavior must not change because the Agent will ignore or fail to compile on new variants until a later Agent slice handles them. Implementation should update any provider-only tests, but full Agent handling is intentionally deferred.

## Context

`src/provider/types.rs` defines reasoning lifecycle events:

```rust
ProviderEvent::TextDelta(String)
ProviderEvent::ReasoningSummaryDelta { provider_id, delta }
ProviderEvent::ReasoningTextDelta { provider_id, delta }
ProviderEvent::ReasoningStarted { provider_id }
ProviderEvent::ReasoningDone(ProviderReasoningItem)
ProviderEvent::Done { stop_reason }
ProviderEvent::Error(ProviderError)
```

The tool-call additions use the Responses output item's `item_id` for streaming lifecycle correlation. `call_id` is preserved on `ToolCallStarted` because it correlates a later `function_call_output` input item with the original function call.

`src/provider/responses_client.rs` owns the shared Responses stream parser used by both `openai.rs` and `openrouter.rs`. It currently parses:
- `response.output_text.delta`
- `response.content_part.delta`
- `response.completed`
- `response.done`
- `response.failed`
- `response.incomplete`
- `[DONE]`

All other event types are ignored.

OpenRouter docs show relevant streaming event types:
- `response.reasoning.delta`
- `response.output_item.added` with `item.type == "function_call"`
- `response.function_call_arguments.done`

Raw `response.reasoning.delta` content is distinct from visible reasoning summaries and is normalized as `ReasoningTextDelta`.

OpenAI docs show the same high-level Responses item model:
- `reasoning` output items
- `function_call` output items
- `function_call_output` input items correlated by `call_id`

The provider layer should normalize enough information for the Agent to later map:
- reasoning events to `ThinkingItem`
- function-call events to `ToolItem`

## Architecture

Use Approach A: add provider events only.

The provider layer remains an effectful adapter. It does not own Agent state or execute tools. Its responsibility is to decode provider wire events into normalized `ProviderEvent`s.

Recommended `ProviderEvent` additions:

```rust
ReasoningTextDelta {
    provider_id: Option<String>,
    delta: String,
},
ToolCallStarted {
    item_id: String,
    call_id: String,
    name: String,
},
ToolCallArgumentsDelta {
    item_id: String,
    delta: String,
},
ToolCallArgumentsDone {
    item_id: String,
    arguments: String,
}
```

Notes:
- `ReasoningTextDelta` preserves raw provider reasoning separately from visible `ReasoningSummaryDelta` content.
- `ReasoningStarted` and `ReasoningDone` model Responses reasoning lifecycle items.
- `ToolCallStarted` is emitted from `response.output_item.added` when `item.type == "function_call"` and carries `item.id`, `item.call_id`, and `item.name`.
- `ToolCallArgumentsDelta` is emitted from `response.function_call_arguments.delta` and correlates with `item_id`.
- `ToolCallArgumentsDone` is emitted from `response.function_call_arguments.done` and `response.output_item.done` for function-call items, and correlates with `item_id`. Consumers must tolerate duplicate completion events when a provider emits both shapes.

Alternative naming if preferred:
- `ToolCallDelta` instead of `ToolCallArgumentsDelta`
- `ToolCallDone` instead of `ToolCallArgumentsDone`

## API Design

No user-facing API changes.

Provider stream contract expands from text-only to event-rich:

```rust
pub enum ProviderEvent {
    TextDelta(String),
    ReasoningSummaryDelta { provider_id: Option<String>, delta: String },
    ReasoningTextDelta { provider_id: Option<String>, delta: String },
    ReasoningStarted { provider_id: Option<String> },
    ReasoningDone(ProviderReasoningItem),
    ToolCallStarted { item_id: String, call_id: String, name: String },
    ToolCallArgumentsDelta { item_id: String, delta: String },
    ToolCallArgumentsDone {
        item_id: String,
        arguments: String,
    },
    Done { stop_reason: StopReason },
    Error(ProviderError),
}
```

`Done` remains the terminal generation event for the provider call. Tool-call argument completion is not terminal for the stream by itself.

## Data Model

No persisted data changes.

No request model changes.

No Agent `Session`, `Turn`, or `Item` changes in this slice.

## Trade-offs

### Approach A: Add Provider Events Only

Pros:
- smallest safe provider slice
- clean boundary
- no premature tool policy

Cons:
- cannot complete a real tool loop until Agent work is added

Why it wins:
- the user explicitly scoped this work to `src/provider/`

### Approach B: Provider Events Plus Request Tool Definitions

Pros:
- more end-to-end provider contract coverage

Cons:
- provider would start owning tool policy and dummy tool definitions that belong above it

Why it loses:
- it expands beyond the requested provider-only slice

### Approach C: Generic Responses Item Model

Pros:
- closer to OpenAI's item model

Cons:
- larger abstraction before Agent consumption exists

Why it loses:
- it adds abstraction pressure without a current consumer inside the provider boundary

## Parser Compatibility

- Existing Responses event shapes preserve their lenient handling of malformed payloads.
- Newly supported reasoning and function-call event shapes return `ProviderError::Parse` when required fields are missing or tool-call correlation IDs are empty.
- Unknown event types and unsupported output item types remain ignored.
