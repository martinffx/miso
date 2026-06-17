# Agent

This context defines the language for the Agent-owned session model: durable sessions, ordered turns, durable items, and live events.

## Language

**Agent**:
The runtime boundary that owns the active Session and advances it in response to user input and provider output.
_Avoid_: UI, product.

**Session**:
A durable conversation context owned by the Agent.
_Avoid_: Transcript, in-memory state only.

**Session Store**:
The durable storage boundary for Sessions.
_Avoid_: Auth store, config file.

**Session Record**:
The serialized durable representation of one Session in the Session Store.
_Avoid_: Session when the stored form matters.

**Turn**:
The canonical ordered unit inside a Session.
_Avoid_: Entry, message.

**User Turn**:
A Turn that carries user-authored content blocks.
_Avoid_: Prompt when referring to durable session history.

**Pending User Turn**:
A User Turn already recorded in the Session but not yet included in a provider call.
_Avoid_: Draft, unsent message.

**Pending User Turn Queue**:
The ordered list of Pending User Turn identifiers waiting for the next provider call.
_Avoid_: Composer buffer, raw message queue.

**Assistant Turn**:
A Turn that carries agent-authored durable Items.
_Avoid_: Response stream when the durable record matters.

**Summary Turn**:
A Turn that carries a Session Summary into a compacted child Session.
_Avoid_: Assistant turn, system turn.

**Item**:
A durable renderable unit inside an Assistant Turn.
_Avoid_: Event when referring to persisted content.

**Thinking Item**:
A durable Item that captures provider-visible thinking content.
_Avoid_: Hidden chain of thought, token stream.

**Tool Item**:
A durable Item that represents one tool interaction, including request, status, and result.
_Avoid_: Tool call event, tool result event as separate durable units.

**Response Item**:
The final user-facing assistant content inside an Assistant Turn.
_Avoid_: Provider response.

**Event**:
A live runtime signal that updates Session projection or durable Items while work is in flight.
_Avoid_: Durable history unit.

**Session Projection**:
The rendered or provider-facing view derived from the Agent-owned Session.
_Avoid_: Session itself.

**Agent Command**:
A request sent to the Agent boundary, such as enqueueing user input or interrupting work.
_Avoid_: UI-only command.

**Session Switch**:
An Agent-owned runtime transition that persists the current interruption boundary, then makes another stored Session active.
_Avoid_: UI file load, worktree switch.

**Agent Event**:
An event emitted by the Agent boundary toward the UI.
_Avoid_: Turn, Item.

## Diagram

### User Turn Sequence

```mermaid
sequenceDiagram
    participant User
    participant UI
    participant Agent
    participant Session
    participant Provider
    participant SessionStore

    User->>UI: submit user turn
    UI->>Agent: Agent Command
    Agent->>Session: append User Turn
    Agent->>Provider: send Prompt Projection as Provider Request
    Provider-->>Agent: stream Provider Events
    Agent->>Session: update Thinking Item
    Agent->>Session: update Tool Item
    Agent->>Session: finalize Response Item
    Agent->>SessionStore: persist Session
    Session-->>UI: Session Projection
    UI-->>User: render updated session
```

## Example Dialogue

Developer: "Does the UI own the conversation?"

Domain expert: "No. The `Agent` owns the `Session`. The UI renders a `Session Projection`."

Developer: "When the model streams output, do we persist every event forever?"

Domain expert: "No. `Event`s update durable `Item`s inside an `Assistant Turn`. The resumed Session should render Items, not replay raw runtime signals."

Developer: "What gets stored on disk?"

Domain expert: "A `Session Record` in the `Session Store`, representing one durable `Session`."

Developer: "If the user submits another message while the assistant is still streaming, is that message outside the session until the next call starts?"

Domain expert: "No. The submitted content becomes a `Pending User Turn` in the `Session` immediately. The `Pending User Turn Queue` only tracks which recorded User Turns still need to be included in the next provider call."

Developer: "If the user switches sessions while output is still streaming, does the UI load the file directly?"

Domain expert: "No. `Session Switch` is owned by the `Agent`. The current in-flight `Assistant Turn` becomes interrupted at a persistence boundary, then the requested stored `Session` becomes active and emits a new `Session Projection`."
