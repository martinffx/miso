# ADR-0014: React-Style Components, Stores and a Frame Tick

## Status

Accepted. Refines [ADR-0008](0008-event-driven-layered-architecture.md) and amends [ADR-0013](0013-lazy-typed-views-over-the-published-session.md) (the blocking wake and `WatchPort` go; typed access and `Same`-gated change detection stand). Builds on [ADR-0003](0003-type-driven-simplification-and-file-size.md) and [ADR-0012](0012-change-detection-by-structural-sharing.md). An earlier draft of this ADR, "Elm Architecture for UI Components", was never merged and is replaced by this text.

## Context

ADR-0008 says `update` is the one place UI state changes, but a draw also recorded state (the prompt's arming, `ScrollList`'s seen/scroll), and a scroll extent is only known at draw time. An Elm-style fix (state in the Model, a draw report applied as a message, a second draw) fought tuirealm, whose components are retained, hold local state and take events through `on`. It left the Model as the hub for every view's state. The Session is an immutable value shared by pointer and ratatui diffs buffers, so a draw costs little CPU and the machinery that avoids or schedules draws earned little.

## Decision

**A component is a tuirealm component.** It owns its local state, selects what it shows from the stores in `view`, keeps expensive derived values in a `Memo` (`src/ui/component/memo.rs`), and handles its own events in `on`. State that the root layout or several components need is lifted into the UI Store. A draw may clamp what it shows in its own state and writes nothing else.

**Shared state lives in two stores.** The Agent Store (`src/ui/store/agent.rs`) is the UI's one seam to the Agent: it pins one root Session per frame, sends `Command`s, and records when the Agent is gone. The UI Store (`src/ui/store/ui.rs`) is a concrete reducer for UI facts. Both are held through `Shared<S>` handles. A selector is a function from the stores' state to the value a component needs; a scan goes through a `Memo` it is handed. Selectors belong to no component. The Screen (what is shown and who has the keys) is derived from them, never stored.

**The UI renders on a 16 ms frame tick.** Only the frame `Tick` draws. Each frame reads the terminal size, drains background results, observes the Agent (Agent-closed flag first, then the Session, then focus), and draws. Observing the Session runs named steps, each gated on whether its slice moved between the previous and the new root, so a publish repeats only the steps whose slice moved. Effects are not a primitive.

## Considered Options

- **Elm: state in the Model, a draw report applied as `UiMsg::Drawn`, a second draw.** Rejected: it fights tuirealm and keeps the Model as the hub.
- **A generic `Store<S, A>` with subscriptions (zustand-style).** Rejected for the reasons in ADR-0013. The stores are pull-based, with no subscriptions and no config store until a second `miso.toml` field needs one. *Amended 2026-11-14: the Agent publishes config in the Session's live state, and the UI sends `SetSetting`; the UI still keeps no config store.*
- **A `use_effect` primitive.** Rejected: most of what it would run depends on earlier observations, and a generic primitive hides the order that the named steps make explicit.
- **Deriving everything with `Memo`.** Rejected: queue order, launch order, delivery and the hold depend on history a Session no longer states.

## Consequences

- Idle CPU runs at the frame rate: the loop wakes 60 times a second even when nothing changed.
- An unchanged draw is not free: ratatui writes no cells, but each draw still writes about 25 bytes (SGR reset, cursor hide) and flushes the tty, so an idle Miso writes to the terminal about 60 times a second (before this ADR, about 4). Accepted.
- Component handlers are no longer pure: state changes in `on`, in the frame steps and in a component's own draw.
- Layout depends on state lifted into the UI Store (checklist expansion, the frame phase). The Screen reads Model-owned state (the prompt band, the mounted permissions panel, the inspected child), none of it copied into the UI Store.
- A keypress or a publish shows up to one frame (16 ms) later; each event is still handled fully, one per `app.tick`, before the next.
- `UiMsg` stays the components' output channel: `on` returns a `UiMsg` when the effect needs state the Model owns (the picker, history, the composer, the prompt queue), and `Model::update` handles it. A component that already holds the store it acts on dispatches to it directly (the permissions panel sends its rule Commands to the Agent Store). `AgentViews` is decided: it stays Model-held behind a `Shared` handle, components select from it, and nothing is copied into the UI Store (miso-n7i6.45).
- Resolves miso-tksp by ownership, not by rule: the prompt's arming (`Arming` in `src/ui/realm/components/prompt.rs`) is the prompt component's own state.
