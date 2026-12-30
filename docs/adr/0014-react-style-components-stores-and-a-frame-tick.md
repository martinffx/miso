# ADR-0014: React-Style Components, Stores and a Frame Tick

## Status

Accepted. Refines [ADR-0008](0008-event-driven-layered-architecture.md) and amends [ADR-0013](0013-lazy-typed-views-over-the-published-session.md) (the blocking wake and `WatchPort` go; typed access and `Same`-gated change detection stand). Amended 2026-11-28 (leaf stores, no root Model), 2026-12-23 (the scroll position is a UI Store fact) 2026-12-27 (Component and View) and 2026-12-28 (the frame clock). Builds on [ADR-0003](0003-type-driven-simplification-and-file-size.md) and [ADR-0012](0012-change-detection-by-structural-sharing.md). An earlier draft of this ADR, "Elm Architecture for UI Components", was never merged and is replaced by this text.

## Context

ADR-0008 says `update` is the one place UI state changes, but a draw also recorded state (the prompt's arming, `ScrollList`'s seen/scroll), and a scroll extent is only known at draw time. An Elm-style fix (state in the Model, a draw report applied as a message, a second draw) fought tuirealm, whose components are retained, hold local state and take events through `on`. It left the Model as the hub for every view's state. The Session is an immutable value shared by pointer and ratatui diffs buffers, so a draw costs little CPU and the machinery that avoids or schedules draws earned little.

## Decision

**A component is a tuirealm component.** It owns its local state, selects what it shows from the stores in `view`, keeps expensive derived values in a `Memo` (`src/ui/component/memo.rs`), and handles its own events in `on`. State that the root layout or several components need is lifted into the UI Store. A draw may clamp what it shows in its own state and writes nothing else.

**Shared state lives in three stores.** The Agent Store (`crates/ui/store/src/agent.rs`) is the UI's one seam to the Agent: it pins one root Session per frame, sends `Command`s, and records when the Agent is gone. The UI Store (`crates/ui/store/src/ui.rs`) is a concrete reducer for UI facts. The Composer Store (`crates/ui/store/src/composer.rs`) holds the draft, its cursor and Composer History. All are held through `Shared<S>` handles. A selector is a function from the stores' state to the value a component needs; a scan goes through a `Memo` it is handed. Selectors belong to no component. The Screen (what is shown and who has the keys) is derived from them, never stored.

**The UI renders on a 16 ms frame tick.** Only the frame `Tick` draws. Each frame reads the terminal size, drains background results, observes the Agent (Agent-closed flag first, then the Session, then focus), and draws. Observing the Session runs named steps, each gated on whether its slice moved between the previous and the new root, so a publish repeats only the steps whose slice moved. Effects are not a primitive. *Amended 2026-12-28: the Tick is no longer every 16 ms; see the frame clock amendment below.*

## Considered Options

- **Elm: state in the Model, a draw report applied as `UiMsg::Drawn`, a second draw.** Rejected: it fights tuirealm and keeps the Model as the hub.
- **A generic `Store<S, A>` with subscriptions (zustand-style).** Rejected for the reasons in ADR-0013. The stores are pull-based, with no subscriptions and no config store until a second `miso.toml` field needs one. *Amended 2026-11-14: the Agent publishes config in the Session's live state, and the UI sends `SetSetting`; the UI still keeps no config store.*
- **A `use_effect` primitive.** Rejected: most of what it would run depends on earlier observations, and a generic primitive hides the order that the named steps make explicit.
- **Deriving everything with `Memo`.** Rejected: queue order, launch order, delivery and the hold depend on history a Session no longer states.

## Consequences

- Idle CPU runs at the frame rate: the loop wakes 60 times a second even when nothing changed. *Amended 2026-12-28: replaced; see the frame clock amendment below.*
- An unchanged draw is not free: ratatui writes no cells, but each draw still writes about 25 bytes (SGR reset, cursor hide) and flushes the tty, so an idle Miso writes to the terminal about 60 times a second (before this ADR, about 4). Accepted. *Amended 2026-12-28: an unchanged frame now writes nothing.*
- Component handlers are no longer pure: state changes in `on`, in the frame steps and in a component's own draw.
- Layout depends on state lifted into the UI Store (checklist expansion, the frame phase, the inspected child), and the open picker lives there too. The Screen reads the stores only, with no component or root object holding state for it (delivered by the amendment below).
- A keypress or a publish shows up to one frame (16 ms) later; each event is still handled fully, one per `app.tick`, before the next. *Amended 2026-12-28: a frame is 8.33 ms, or 40 ms after a rest.*
- A component acts on the stores it holds and returns no message for state it can reach; `UiMsg` narrows to `Tick` and background results only (see the 2026-11-28 amendment).
- Resolves miso-tksp by ownership, not by rule: the prompt's arming (`Arming` in `src/ui/realm/components/prompt.rs`) is the prompt component's own state.

## Amendment 2026-11-28: leaf stores and no root Model

Refines the Decision; the spec is [`docs/specs/2026-11-27-model-god-object/design.md`](../specs/2026-11-27-model-god-object/design.md). `src/ui/realm/model.rs` had become the hub this ADR rejected: it held the Composer, the prompt band, the pickers and `AgentViews`, and pushed state into components. It was deleted across the four stacked PRs of the spec.

- **Stores never call stores.** Every store is a leaf: none holds or calls another, so a `Shared` (`RefCell`) double borrow cannot be written. A component, a step or the Runtime that changes two stores calls each in turn (submit is an Agent Store call, then a Composer Store call).
- **Store or local.** State goes in a store only if someone besides its owner reads it: the layout, the Screen, a step or another component. Otherwise it is component-local (picker query and rows, prompt tabs and arming, the Inspector's scroll).
- **No root Model.** Its work splits into the Runtime (terminal, Application, store handles, the frame), the App view (a pure layout function over the Screen) and free step functions gated on their slice. The Runtime holds no UI state.
- **The Composer is a controlled input.** Its draft, cursor, history and argument hint live in a Composer Store. The Composer edits its plain text editor, dispatches `edit`, and resets the editor when the store's draft is no longer the one it last synced, so other writers write the store directly.
- **The Agent Store is the agent client.** It holds everything the UI knows about the Agent: the pinned Session, awaiting submission, pending model, waiting prompts and child agents. Prompts select their payloads and dispatch `decide` and `reply`.
- **`AgentViews` is reversed** (miso-n7i6.45): it is deleted. Child agents and delivered results move to the Agent Store; hidden and inspected children to the UI Store; scroll to the Inspector.
- **`UiMsg` narrows** to `Tick` and background results. Components no longer return intent messages and `Model::handle` is gone.
- **Pickers.** A Picker is a component driven by a UI Store open request. Modal pickers take focus; inline pickers (`/`, `@`) leave it with the Composer, which forwards navigation keys through the UI Store.

## Amendment 2026-12-23: the scroll position moved to the UI Store

The Transcript replaced the Agent Inspector, and its scroll, named above as component-local, is now the Position in the UI Store's transcript slice. The store-or-local rule is unchanged: a new Session and a change of Viewed Agent reset it. The Composer reads it too: in Fullscreen Mode its Esc follows a held view before anything else.

## Amendment 2026-12-27: Component and View

What this ADR calls a component is now a View: state ownership, Selectors, `Memo`, stores and the frame tick apply to Views unchanged. Component now means the reusable part that draws Props, as in tuirealm.

The Runtime holds no UI state, and holds no Stream Section either: Scrollback Mode, which was the one exception, is removed ([ADR-0024](0024-fullscreen-mode.md)). The UI Store held it before, and the Stores and the Components no longer know each other ([ADR-0025](0025-workspace-crates.md)).

## Amendment 2026-12-28: the frame clock

**Decision.** One frame clock port (`crates/ui/app/src/realm/frame_clock.rs`) waits for terminal input until the next frame is due, then sends the `Tick`. A due `Tick` goes before waiting input. The clock beats every 8.33 ms (120 a second) while input comes or frames change the screen, and every 40 ms after 50 ms without either. Two changed frames within 100 ms end a rest, so slow frames do and a blinking cursor does not; a Find that is still searching counts as a changed screen. `Tick`s queued behind a slow frame merge into it: one dispatched within a sixteenth of the interval of its end does not draw. An unchanged frame writes nothing to the terminal.

**Why.** The separate waits for input and for the `Tick` added up to about 24 ms a frame. A higher rate that never rested would spend idle CPU for nothing.

**Consequences.** These replace the 60 wakes and the writes of an idle Miso above.

- An idle Miso wakes about 25 times a second.
- An unchanged frame still runs the frame's steps and draws into the buffer, so idle CPU is not zero.
- Input ends a rest, so what it changes is drawn within 8.33 ms. New output after a rest is drawn within 40 ms.
- A `Tick` is not a unit of time. Anything that moves by itself goes by the clock: edge scrolling moves at most one row every 12 ms, which is every second `Tick`, about 60 rows a second.
