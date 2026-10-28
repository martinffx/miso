# ADR-0013: Lazy Typed Views over the Published Session

## Status

Accepted. Amends [ADR-0008](0008-event-driven-layered-architecture.md) and builds on [ADR-0011](0011-session-as-persistent-shared-state.md) and [ADR-0012](0012-change-detection-by-structural-sharing.md). Its caches sentence is to be amended by [ADR-0014](0014-elm-architecture-for-ui-components.md) (Proposed; lands in T16-T22).

## Context

The Model polled the published Session every frame, copied slices of it into its own fields, and pushed them to components as untyped tuirealm attributes. The loop woke every 16 ms to poll, and any change re-ran the whole sync pipeline. Components could see state of a different age than the Model, and `model.rs` was the place every Session-derived rule lived.

## Decision

**Publishes are messages.** A `WatchPort` turns each publish into `UiMsg::SessionChanged`, and the loop blocks between events. Nothing polls.

**Views take typed props.** Each view is built from `Props` produced by an O(1) selector over the Session. Before it updates, it compares the new props with its last ones using `Same` (ADR-0012) and skips the update when they are `Same`, as Elm's `Html.lazy` does. Memos only; UI state has one owner; nothing is written back from drawing ([ADR-0014](0014-elm-architecture-for-ui-components.md)).

**Effects run once per change.** Work that reacts to the Session runs in `update`, guarded by the slice it depends on (`SessionDelta`, a pure value over two Sessions in `model/session_delta.rs`), so a change triggers it once. `sync_transcript` runs once after the batch of updates, before `view()`.

**The generic layer is miso-free.** `src/ui/component` imports only `crate::identity` and can move into its own crate unchanged. No `Attribute::Custom` key or JSON crosses from the Model to a view; the composer keeps its own input attributes.

## Considered Options

- **A zustand-style store with per-selector subscriptions.** Rejected: it mirrors slices into Model fields, can show different Session versions in one frame, and duplicates `LiveSession`.
- **tuirealm attributes or `PropPayload::Any`.** Rejected: it boxes on every push, compares deeply by default, and fails at runtime on a wrong type.
- **Caching rendered buffers.** Rejected: copying a buffer costs about as much as drawing it. The work worth skipping is deriving what to draw.
- **Per-frame polling.** Rejected: it runs sync work with nothing changed and wakes the loop for no reason.

## Consequences

- `src/ui/realm/model.rs` is about 3,400 production lines (excluding `#[cfg(test)]` items), down from about 3,600 at 51065e7.
- Selectors run every frame and must stay O(1). A selector that walks the transcript brings the per-frame cost back. The one exception is the permissions panel, which compares the Session shell rules by value; they are bounded by `MAX_SESSION_PERMISSION_RULES` (256), and its startup rules are shared by `Arc`.
- Effects need harness tests: a missed guard reruns an effect on every change.
- The `async-ports` tokio feature of tuirealm is a new dependency.
- `sync_transcript` is a second place, besides `update`, where Session-derived work runs.
- The Tick still redraws every 250 ms, and a `Same` check that falsely says "changed" costs one extra update.
