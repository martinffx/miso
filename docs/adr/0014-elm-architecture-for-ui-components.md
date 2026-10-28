# ADR-0014: Elm Architecture for UI Components

## Status

Proposed. Refines [ADR-0008](0008-event-driven-layered-architecture.md) and amends [ADR-0013](0013-lazy-typed-views-over-the-published-session.md) (its caches sentence, in place, since 0013 is not yet merged). Builds on [ADR-0003](0003-type-driven-simplification-and-file-size.md) and [ADR-0012](0012-change-detection-by-structural-sharing.md).

## Context

ADR-0008 says `update` is the one place UI state changes, but `view()` also records state: it records the prompt's arming/drawn state (Disarmed to ShownAt) and `ScrollList`'s seen/scroll, and ADR-0013 let views keep "caches of derived data". Nothing said which of these a draw may do, so each view invented its own rule (tracker miso-tksp).

## Decision

**A component is a convention, not a trait.** It has `State` (owned, never mirrored), `Props` (the output of an O(1) selector), a `Msg`, `update(&mut State, &Props, Msg)`, and a draw that never changes `State`.

**A draw returns a report of what it actually showed.** The loop dispatches it as `UiMsg::Drawn(report)` and `update` applies it. If that changed the Model, the loop draws once more, at most twice per wake.

**Five rules:**

1. One owner per piece of UI state.
2. Draw reads `State` and `Props`. It may keep a memo that cannot change its output.
3. Nothing is written back from drawing, except by `Drawn` through `update`.
4. State changes only in `update`, plus `sync_transcript` (ADR-0013).
5. The loop draws once per event wake and has no redraw flag.

**Mapping from React.** `useState` is `State` plus `update`, owned by exactly one component or by the Model. `useContext` is theme, size and clock passed in `Props` (the rest of `Props` is a selector over the Session), with no prop drilling and no shared mutable store. `useMemo` is a memo filled lazily in draw and dropped in `update`, allowed only because its result cannot differ from recomputing. `Same` (ADR-0012) plays the part of the dependency array.

The Composer and its embedded textarea are exempt: they keep their own input state.

## Considered Options

- **React-style state inside views.** Rejected: hidden state that a test cannot drive through `update`.
- **ratatui `StatefulWidget`-style mutation at draw.** Rejected: it is the miso-tksp bug, since a draw changes what the next event sees.
- **An `&self` render signature for every view.** Rejected: memos need interior mutability or a clone, and the report is simpler.
- **A generic component trait now.** Rejected: a convention costs nothing and the shapes are still settling.
- **The redraw flag.** Rejected: it is state written by `update` and read by the loop. Drawing once per wake is cheap with lazy views.
- **A zustand-style store.** Rejected for the reasons in ADR-0013.

## Consequences

- Closes miso-tksp: `view()` no longer arms anything. It reports what it showed, and `update` arms.
- A fact learned only by drawing (such as the width a prompt was shown at) reaches `update` one draw late. The first frame after a change may therefore be drawn twice. A dwell timer starts from the report, not from the publish.
- Every view that needs drawn facts must name them in a report type.
- Rule 4 leaves `sync_transcript` as a second writer, as in ADR-0013.
- Accepted once the migration lands.
