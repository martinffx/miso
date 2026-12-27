# ADR-0008: Event-Driven Layered Architecture

## Status

Accepted. The `AgentEvent` contract is superseded by [ADR-0011](0011-session-as-persistent-shared-state.md): the Agent now reaches the UI by publishing its Session, and the UI holds a read-only view of it. How the UI observes that Session is set by [ADR-0013](0013-lazy-typed-views-over-the-published-session.md), as amended by [ADR-0014](0014-react-style-components-stores-and-a-frame-tick.md): the UI renders on a 16 ms frame tick, and Views own their local state and select from stores, so `Model::update` is no longer the one place UI state changes. The rest stands. The `SessionView` seam is superseded by [ADR-0015](0015-agent-daemon-and-client-protocol.md) (2026-12-11): Clients reach the Agent daemon through a protocol and keep their own Replica.

## Context

Miso is three components with different reasons to change: the UI renders and takes input, the Agent owns the Session and runs the work, and the Provider talks to a model service. `MisoApp` (`src/app.rs`) wires them together. The code already follows a clear shape, but nothing records it, so each new feature has to rediscover where state lives and which way messages flow. Without a written rule, shortcuts such as a UI call straight into a provider, or an Agent type that knows about widgets, are easy to add and expensive to remove.

## Decision

**The UI is an Elm-style loop.** Input becomes a `UiMsg` (`crates/ui/views/src/types.rs`) that the Runtime (`crates/ui/app/src/realm/run.rs`) handles, or a change to a View's own state, as [ADR-0014](0014-react-style-components-stores-and-a-frame-tick.md) sets out; `view` renders from that state. The Runtime reads the published Session once per frame through the Agent Store; the UI never writes the Session. Anything the UI wants done in the world leaves `update` as a `Command`.

**The Agent is an event-driven actor that owns the Session.** It receives `Command`s (`crates/agent/loop/src/command.rs`) over a channel created in `MisoApp` and publishes its Session to the UI. State changes settle through reducers (for example `crates/agent/loop/src/agent_loop/work.rs`) so a transition is a function of the current Session and one event. IO (provider streams, the session store, shell, the filesystem) stays at the edges of the loop. This ADR does not require the Agent loop to become a single reducer; it requires that the Agent keeps owning the Session and keeps reaching the UI only by publishing the Session.

**The layers are separated by direction of dependency:**

- The UI reaches the Agent only through `Command` and `SessionView`. The UI does not call Agent methods or hold Agent state, and the Agent does not import `crate::ui`. (Amended 2026-12-11: SessionView and the published watch were removed; Clients and tests read the Session through the Feed (a Replica) — see `docs/specs/2026-12-10-session-view-removal/`.)
- The Agent reaches a model service only through `trait Provider` (`crates/core/src/provider/trait_def.rs`). It gets one from `trait Providers` (`crates/core/src/providers.rs`). The UI does not import a provider crate.
- Providers take Miso types in and return Miso types out. Wire formats are parsed into `ProviderEvent`s once, inside the provider (ADR-0003, parse, don't validate), and nothing downstream sees them.
- Providers may use the Agent's domain types (`PromptProjection`, `CallSettings`) but never `crate::ui`.

The protocol may name UI concepts the Agent has to relay, such as `UiPicker`, because the Agent resolves slash text. That is the one place the contract mentions the UI, and it is revisited if a non-TUI client ever consumes it. (Amended 2026-12: `UiPicker` and `ProviderEntry` are deleted. The Client resolves pure-UI built-ins itself, and the protocol no longer names UI concepts. See [ADR-0015](0015-agent-daemon-and-client-protocol.md) and `docs/specs/2026-12-01-agent-daemon`.)

Enforced in code review, like ADR-0003. (Amended 2026-12-27: crate boundaries now enforce the layers as the crates are extracted; code review still covers the rest. See [ADR-0025](0025-workspace-crates.md).)

## Consequences

Each component can be tested through its own boundary: the UI by feeding `UiMsg`s and asserting on frames, the Agent by sending `Command`s and asserting on the published Session with a fake provider, the Provider by feeding recorded wire streams. Adding a new client or provider means implementing one side of an existing contract.

The cost is indirection: a UI action that needs the Agent takes a round trip over a channel, and every new capability needs a protocol variant before either side can use it. The Agent loop is still large and has several `select!` sites; this ADR leaves that alone and only fixes who owns state and which way messages flow.
