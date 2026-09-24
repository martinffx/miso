# Agent

This context defines the language for the Agent-owned session model: durable sessions, ordered turns, durable items, steering input, and live events.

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

**Instruction File**:
Runtime-only context loaded before Agent startup and appended to provider-facing System Context for future calls. Instruction Files do not become Turns, Items, or Session Record content.
_Avoid_: User Turn, System Turn, durable Session history.

**Turn**:
The canonical ordered unit inside a Session.
_Avoid_: Entry, message.

**User Turn**:
A Turn that carries one or more user-authored User Items.
_Avoid_: Prompt when referring to durable session history.

**User Item**:
One user-authored message inside a User Turn.
_Avoid_: Command payload, raw input line.

**Pending User Turn**:
A durable User Turn that accumulates steering input for the next provider call while assistant work is still active.
_Avoid_: Draft, Composer buffer, raw message queue.

**Submitting User Turn**:
A User Turn currently being submitted to the Provider and waiting for the first Provider Event.
_Avoid_: Assistant turn, streaming response.

**Done User Turn**:
A User Turn that has been accepted into Provider-facing history.
_Avoid_: Completed assistant response.

**Steering**:
User-authored input captured while an Assistant Turn is already active, accumulated in the Pending User Turn, and submitted at the first safe boundary.
_Avoid_: Cancel, retry, tool response.

**Assistant Turn**:
A Turn that carries one or more assistant-authored Assistant Items.
_Avoid_: Response stream when the durable record matters.

**Assistant Item**:
One durable assistant-authored unit inside an Assistant Turn.
_Avoid_: User item, raw event.

**Summary Turn**:
A Turn that carries a Session Summary into a compacted child Session.
_Avoid_: Assistant turn, system turn.

**Item**:
A durable renderable unit inside a Turn.
_Avoid_: Event when referring to persisted content.

**Reasoning Item**:
A durable Item that captures provider reasoning continuity metadata and visible reasoning summary text. The UI may label this as Thinking, but the durable Agent model treats it as provider reasoning, not raw chain-of-thought.
_Avoid_: Hidden chain-of-thought, raw reasoning tokens, ordinary assistant response text.

**Tool Item**:
A durable Item that represents one tool interaction, including request, status, and result.
_Avoid_: Tool call event, tool result event as separate durable units.

**Shell Call**:
One Provider-requested Shell Tool invocation, represented by a Tool Item and correlated by its Provider call identity. Its canonical command and resolved interpreter are fixed before approval.
_Avoid_: Shell session, background job.

**Approval Batch**:
The immutable Agent-owned DTO for Shell Calls emitted by one Provider response, including item identities, canonical commands, timeouts, decisions, Workspace Root, and resolved shell. The UI reviews this data before approved calls execute.
_Avoid_: Provider stream, permission policy.

**Tool Answer**:
A user-authored or tool-produced response recorded on the matching Tool Item inside the current Assistant Turn.
_Avoid_: Pending User Turn, steering input, standalone item.

**Response Item**:
The final user-facing assistant content inside an Assistant Turn.
_Avoid_: Provider response.

**Awaiting Tool Response**:
An Assistant Turn state where the assistant is paused until a matching Tool Item receives its response or result.
_Avoid_: Idle, pending steering, Awaiting User Input when the response may come from a non-human tool.

**Assistant Continuation**:
Provider work that resumes an Awaiting Tool Response Assistant Turn after the matching Tool Item reaches a terminal state, without creating a new User Turn.
_Avoid_: Steering submission, new user message.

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

## Operational Rules

- A `Pending User Turn` is ready to submit to the Provider. A `Submitting User Turn` is not ready; it means the Provider request has already started and the Agent is waiting for the first Provider Event.
- `Submitting User Turn` checks exist for recovery and control paths only. If the request is cancelled, switched away, shut down, or fails before the first Provider Event, the Agent converts the submitting turn back to the single `Pending User Turn`.
- The `Session` owns that submitting-to-pending recovery merge because it enforces the durable single-pending-turn invariant. If separate steering input already exists, recovery merges it into the recovered pending turn rather than leaving two pending user turns.
- Stored `Awaiting Tool Response` turns recover as `Interrupted` on startup or session switch. Only open `Pending` or `Running` tool items are marked `Cancelled`; terminal tool items keep their status and output.
- A Shell Call moves from `AwaitingApproval` through durable `Approved` authority before it can run. Restoring an awaiting, approved, or running Shell Call records a structured `Interrupted` result and never preserves execution authority.
- An approval decision commits in memory only after its Session Record is durably written. A persistence failure retains the previous decision and permits retry.
- Open Tool Item states are valid only inside an active Assistant Turn. Approval-only lifecycle states belong to Shell Calls and are rejected on other tool kinds during Session validation.
- `AgentEvent::SessionSnapshot` intentionally carries a full cloned `Session` for now. This keeps the Agent-to-UI boundary simple and deterministic; revisit delta or latest-value delivery only if measured streaming performance requires it.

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

    User->>UI: submit first user item
    UI->>Agent: Agent Command
    Agent->>Session: append Submitting User Turn
    Agent->>Provider: send Prompt Projection as Provider Request
    Provider-->>Agent: first Provider Event
    Agent->>Session: mark User Turn done
    Agent->>Session: start Assistant Turn
    User->>UI: submit steering input
    UI->>Agent: Agent Command
    Agent->>Session: create or append Pending User Turn
    Provider-->>Agent: more Provider Events
    Agent->>Session: update Assistant Items
    Agent->>SessionStore: persist Session
    Session-->>UI: Session Projection
    UI-->>User: render updated session
```

### Steering Boundary

```mermaid
flowchart TD
    ActiveAssistant[Active Assistant Turn] --> PendingTurn[Pending User Turn]
    PendingTurn --> SafeBoundary{First safe boundary?}
    SafeBoundary -->|assistant terminal| SubmitPending[Submit Pending User Turn]
    SafeBoundary -->|cancel| SubmitPending
    SafeBoundary -->|tool reaches terminal with pending steering| InterruptOld[Interrupt previous Assistant Turn]
    InterruptOld --> SubmitPending
```

## Example Dialogue

Developer: "Does the UI own the conversation?"

Domain expert: "No. The `Agent` owns the `Session`. The UI renders a `Session Projection`."

Developer: "When the model streams output, do we persist every event forever?"

Domain expert: "No. `Event`s update durable `Assistant Item`s inside an `Assistant Turn`. The resumed Session should render Items, not replay raw runtime signals."

Developer: "What gets stored on disk?"

Domain expert: "A `Session Record` in the `Session Store`, representing one durable `Session`."

Developer: "If the user submits another message while the assistant is still streaming, is that message outside the session until the next call starts?"

Domain expert: "No. The submitted content becomes or extends the `Pending User Turn` immediately. That turn accumulates `User Item`s for steering until the current assistant work reaches a safe boundary."

Developer: "If the assistant is waiting for a tool response and the user answers, does that start a new User Turn?"

Domain expert: "No. The tool answer is recorded on the matching `Tool Item` in the current `Assistant Turn`. If steering input is pending, the assistant turn is then interrupted and the `Pending User Turn` is submitted next. Otherwise the `Agent` starts an `Assistant Continuation` for the same `Assistant Turn`."

Developer: "If the user switches sessions while output is still streaming, does the UI load the file directly?"

Domain expert: "No. `Session Switch` is owned by the `Agent`. The current in-flight `Assistant Turn` becomes interrupted at a persistence boundary, then the requested stored `Session` becomes active and emits a new `Session Projection`."
