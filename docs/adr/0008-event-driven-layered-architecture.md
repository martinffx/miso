# ADR-0008: Event-Driven Layered Architecture

## Status

Accepted

## Context

Miso is three components with different reasons to change: the UI renders and takes input, the Agent owns the Session and runs the work, and the Provider talks to a model service. `MisoApp` (`src/app.rs`) wires them together. The code already follows a clear shape, but nothing records it, so each new feature has to rediscover where state lives and which way messages flow. Without a written rule, shortcuts such as a UI call straight into a provider, or an Agent type that knows about widgets, are easy to add and expensive to remove.

## Decision

**The UI is an Elm-style loop.** Input and Agent events become a `UiMsg` (`src/ui/realm/types.rs`), `Model::update` (`src/ui/realm/model.rs`) is the one place UI state changes, and `view` renders from that state. The UI holds a projection of the Session, never the Session itself. Anything the UI wants done in the world leaves `update` as a `Command`.

**The Agent is an event-driven actor that owns the Session.** It receives `Command`s and emits `AgentEvent`s (`src/agent/protocol.rs`) over channels created in `MisoApp`. State changes settle through reducers (for example `src/agent/loop_task/scheduler_reducer.rs`) so a transition is a function of the current Session and one event. IO (provider streams, the session store, shell, the filesystem) stays at the edges of the loop. This ADR does not require the Agent loop to become a single reducer; it requires that the Agent keeps owning the Session and keeps talking to the UI only through the protocol.

**The layers are separated by direction of dependency:**

- UI and Agent communicate only through `Command` and `AgentEvent`. The UI does not call Agent methods or hold Agent state, and the Agent does not import `crate::ui`.
- The Agent reaches a model service only through `trait Provider` (`src/provider/trait_def.rs`). The UI does not import `crate::provider`.
- Providers take Miso types in and return Miso types out. Wire formats are parsed into `ProviderEvent`s once, inside the provider (ADR-0003, parse, don't validate), and nothing downstream sees them.
- Providers may use the Agent's domain types (`PromptProjection`, `CallSettings`) but never `crate::ui`.

The protocol may name UI concepts the Agent has to relay, such as `UiPicker`, because the Agent resolves slash text. That is the one place the contract mentions the UI, and it is revisited if a non-TUI client ever consumes it.

Enforced in code review, like ADR-0003.

## Consequences

Each component can be tested through its own boundary: the UI by feeding `UiMsg`s and asserting on frames, the Agent by sending `Command`s and asserting on `AgentEvent`s with a fake provider, the Provider by feeding recorded wire streams. Adding a new client or provider means implementing one side of an existing contract.

The cost is indirection: a UI action that needs the Agent takes a round trip over a channel, and every new capability needs a protocol variant before either side can use it. The Agent loop is still large and has several `select!` sites; this ADR leaves that alone and only fixes who owns state and which way messages flow.
