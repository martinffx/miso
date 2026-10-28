# Effects and the Session

Flow and diagram: `docs/ui-architecture.md` section 1. Decisions: ADR-0011 (Session as shared state), ADR-0012 (`Same`), ADR-0013 (lazy views).

## Path of a publish

1. Agent: `LiveSession` (`src/agent/live_session.rs`) updates the Session copy-on-write and publishes on a `watch` channel only if `!before.same(&after)`.
2. UI: `SessionView` subscribes; `WatchPort` (`src/ui/component/watch_port.rs`) emits a payload-free `AppEvent::SessionChanged`, or `AppEvent::AgentClosed` when the sender drops. `Model::event_listener_config` registers it.
3. `GlobalEvents` (`src/ui/realm/components/global_events.rs`) maps it to `UiMsg::SessionChanged`.
4. `Model::on_session_changed` builds a `SessionDelta` and runs each effect for the slice that moved.
5. `Model::sync_transcript` runs once after the update batch, before the draw.

## Write an effect

1. Add or reuse a slice method on `SessionDelta` (`todos_changed`, `turns_changed`, `children_changed`, `restorations_changed`, `error_changed`, `submission_changed`, `preparation_changed`, `prompt_failures_changed`, `turn_inputs_changed`). A new slice compares the previous and new Session with `Same`.
2. Call the effect from `on_session_changed` inside `if delta.<slice>_changed() { ... }`. An unguarded effect reruns on every publish and is a bug.
3. Make it idempotent: a second run over the same Session changes nothing.
4. If the effect calls the world, emit a `Command` via `send_agent_command_or_error`; never write the Session.
5. Add a `UiHarness` test: publish with `update_published`, assert the effect ran, then publish an unrelated change and assert it did not run again.

## Sync

`sync_transcript` is the one writer besides `update` (ADR-0013); do not add a third. `sync_checklist` and `sync_agent_blocks` also hand props to views and `sync_checklist` writes Model state inside `view()`; it is an exception that T18 deletes, not a pattern. New views use plain `set_props(self.foo_props())`, as `activity_view` does.

## Same and ADR-0012

- `Same` is in `src/identity.rs` with `same_vec`, `same_vec_by` and `same_map` for `imbl` collections.
- It may say "changed" for equal values, never "same" for different ones. Do not hide an interior-mutable value behind an `Arc` that `Same` compares.
- A mutator with nothing to change returns before `make_mut` so the pointer stays the same and nothing publishes.
- Small `imbl` vectors have no pointer identity and fall back to element-wise comparison.

## WatchPort

Wraps a `watch::Receiver`, one fixed event per change, no payload, so coalesced sends still show the latest Session. Tested with a real `watch` channel (in `src/ui/component/watch_port.rs`): once per send, nothing for a `send_if_modified` that reports no change, the close event once.
