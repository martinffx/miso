# The Session and the frame steps

Flow and diagram: `docs/ui-architecture.md` section 1. Decisions: ADR-0011 (Session as shared state), ADR-0012 (`Same`), ADR-0013 (typed views, amended), ADR-0014 (frame tick).

## Path of a publish

1. Agent: `LiveSession` (`crates/agent/session/src/live_session.rs`) updates the Session copy-on-write and updates its followers as it commits or streams; `sync_feed_if_changed` then syncs the Feed's start state when the Session moved (`!before.same(&after)`). The Daemon sends the Feed's updates; the Agent Store's `Remote` (`crates/ui/store/src/agent/remote.rs`) folds them.
2. Nothing wakes the UI. The frame `Tick` (every 8.33 ms, 33 ms at rest) runs `Runtime::begin_frame` (`crates/ui/app/src/realm/run.rs`): terminal size, what the Daemon sent (`drain_inbound`, `take_daemon_git`), then `observe_agent`.
3. `observe_agent` reads whether the Agent is closed, then `observe_session`, which calls `AgentStore::pin_root`, then `steps::agent_closed` if it was closed, then `probe_when_work_ends` and `focus_keys`. The Remote changes only in `drain_inbound`, which runs earlier in the frame, so the closed state and the pinned Session agree and an update folded before the loss still settles its submission.
4. `observe` first drains the replies that settled, then returns early when the root is `Same` as the last one (an outcome-bearing reply that settled can still release the interrupt hold). Otherwise it runs the named steps, each running only when its slice moved between the previous root (`Runtime.observed`) and the new one (`crates/ui/app/src/realm/steps.rs`): new-session reset, checklist, agents, prompt queue and arrival, then settle the submission, restorations, refused prompts (the submission and refusals come from replies, not Session cursors), error and `pending_model`, hold release.
5. In Scrollback Mode `Runtime::prepare_frame` then runs `commit_stream_section` once per frame, before `view`; Fullscreen Mode skips it. A keypress or a publish shows up to one frame later.

## Write a step

1. Add a predicate to `crates/ui/app/src/realm/steps.rs` over `(previous, now)`. Read the slice together with the session id (`moved`). A first root has no previous and moves every slice.
2. Reset keys (the session id, the todo list) compare with `PartialEq`, never `Same`: a false "moved" there loses scroll, selection or the dwell. Other slices compare with `Same`.
3. Call it from `observe_session` in order; it must be idempotent. An unguarded step reruns every frame and is a bug.
4. If it calls the world, send a `Command` through a named Agent Store action; never write the Session.
5. Add a `UiHarness` test: publish, assert the step ran, then publish an unrelated change and assert it did not run again.

## Derived, not stored

The turn summary is `shown_turn` (`crates/ui/store/src/turn.rs`): the UI's override while the turn inputs are unchanged, the live error, the notice, the Interrupted hold, then the Session's own summary. The git probe fires when the shown summary, or the Session's own summary, goes from active to settled (`probe_when_work_ends`; cursors `last_shown`, `last_own`), and once when `observe` reports another root Session (`probe_new_root`). The Screen is `screen` in `crates/ui/store/src/screen.rs`. Store only history a Session no longer states.

## Same and ADR-0012

- `Same` is in `crates/core/src/identity.rs` with `same_vec`, `same_vec_by` and `same_map` for `imbl` collections.
- It may say "changed" for equal values, never "same" for different ones. Do not hide an interior-mutable value behind an `Arc` that `Same` compares.
- A mutator with nothing to change returns before `make_mut` so the pointer stays the same and nothing publishes.
- Small `imbl` vectors have no pointer identity and fall back to element-wise comparison.
