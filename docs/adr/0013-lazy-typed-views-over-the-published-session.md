# ADR-0013: Lazy Typed Views over the Published Session

## Status

Accepted. Amends [ADR-0008](0008-event-driven-layered-architecture.md) and builds on [ADR-0011](0011-session-as-persistent-shared-state.md) and [ADR-0012](0012-change-detection-by-structural-sharing.md). Amended in place by [ADR-0014](0014-react-style-components-stores-and-a-frame-tick.md): the frame tick replaces the blocking wake and its watch port; typed access and `Same`-gated change detection stand. Amended by [ADR-0024](0024-fullscreen-mode.md): the Stream Section is committed each frame in Scrollback Mode only; Fullscreen Mode, the default, has none.

## Context

The Model polled the published Session every frame, copied slices of it into its own fields, and pushed them to components as untyped tuirealm attributes. Any change re-ran the whole sync pipeline. Components could see state of a different age than the Model, and `model.rs` was the place every Session-derived rule lived.

## Decision

**The frame reads the latest publish.** The loop draws on a frame tick. Each frame the Agent Store pins the latest Session once, and the frame's steps run only when that root is not `Same` as the last one. There is no wake port and no publish message; a publish shows up to one frame later. *Amended 2026-12-28: the tick was every 16 ms; its rate is now set by [ADR-0014](0014-react-style-components-stores-and-a-frame-tick.md).*

**Views take typed props.** Each view is built from `Props` produced by an O(1) selector over the Session. Before it updates, it compares the new props with its last ones using `Same` (ADR-0012) and skips the update when they are `Same`, as Elm's `Html.lazy` does. Views own their local state and keep derived values in a `Memo` ([ADR-0014](0014-react-style-components-stores-and-a-frame-tick.md)).

**Effects run once per change.** Work that reacts to the Session runs in named frame steps, each guarded by a predicate over the slice it reads in the previous and the new root (`crates/ui/app/src/realm/steps.rs`), so a change triggers it once. `commit_stream_section` runs once per frame, before `view()`.

**The generic layer is miso-free.** `crates/ui/components/src/memo.rs` and `crates/ui/components/src/scroll_list.rs` import only `miso_core::identity` and can move into their own crate unchanged. No `Attribute::Custom` key or JSON crosses from the Model to a view; the composer keeps its own input attributes.

## Considered Options

- **A zustand-style store with per-selector subscriptions.** Rejected: it mirrors slices into Model fields, can show different Session versions in one frame, and duplicates `LiveSession`.
- **tuirealm attributes or `PropPayload::Any`.** Rejected: it boxes on every push, compares deeply by default, and fails at runtime on a wrong type.
- **Caching rendered buffers.** Rejected: copying a buffer costs about as much as drawing it. The work worth skipping is deriving what to draw.
- **Per-frame polling of the whole sync pipeline.** Rejected: it runs sync work with nothing changed. ADR-0014 keeps the frame tick but each step is gated on its slice having moved, so a frame with no publish does no Session work.

## Consequences

- Selectors run every frame and must stay O(1). A selector that walks the transcript brings the per-frame cost back. The one exception is the permissions panel, which compares the Session shell rules and the Session MCP rules by value; each is bounded at 256 (`MAX_SESSION_PERMISSION_RULES`), and its startup rules are shared by `Arc`.
- Steps need harness tests: a missed cursor reruns a step on every frame.
- `commit_stream_section` runs once per frame, outside the Session steps, because the width, the inspector and the animation phase change without a publish.
- A `Same` check that falsely says "changed" costs one extra step run.
