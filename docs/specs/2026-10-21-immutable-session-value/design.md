# Session as an immutable value

Epic: miso-m3hv. Base: `main @ b619376`, which holds session-shared-state (ADR-0011 holds; `docs/specs/2026-10-18-session-shared-state/design.md`). Decision record: [ADR-0012](../../adr/0012-change-detection-by-structural-sharing.md). Follow-ups: miso-n7i6 (typed memoized UI components), miso-xrq5 (component crate).

## Problem

The Session is already an immutable value published through a `watch` channel, but change detection still uses a counter, `LiveState.revision`, bumped by every `LiveSession::update`.

- Every `update` publishes, even when the closure changed nothing. Streamed tool-call arguments and reasoning text (`loop_task.rs:2353-2384`) change nothing in the Session, yet each delta publishes twice (UI watch and saver watch), wakes the saver and wakes the UI.
- The UI gate is `(id, revision)` (`model.rs:1084-1088`). A bumped revision runs the whole sync pipeline: turn summary, todo scans, `agents.sync`, prompt refresh, a root replan that copies every cached line, and `apply_live_state`. A no-op publish also recomputes the turn summary and so wipes a UI-set `Interrupted` after Ctrl-C.
- The saver's stale-write guard is `saved_revision`. `persist` tags an unpublished Session with the current revision, so a later `update` could overwrite it on disk. Child copies inside `root.live.children` have revisions that rewind or collide (`fail_child` bumps the root's copy, `put_child` replaces it wholesale).

The people affected are Miso users watching a streaming turn (wasted work, a flickering cancel) and developers who must reason about a counter that can lie.

## Scope

**In scope**
- Delete `LiveState.revision`, `bump_revision` and `revision()`.
- `update` publishes only when the Session changed, decided by a pointer comparison.
- Session mutators leave every field pointer-identical when they have no effect.
- The saver writes the latest published Session under its lock; its dirty check is a pointer comparison.
- The cancelled child launch settles through `update`; `LiveSession::persist` is deleted.
- The child forwarder and the UI gate use the `Same` check instead of the revision.
- Add `src/identity.rs` with the `Same` trait; Session, LiveState and SessionKind implement it.
- Write ADR-0012, amend ADR-0011's status, and update the session-shared-state design.md.

**Out of scope** (miso-n7i6)
- Skipping individual UI steps per Session slice; the gate here is one whole-Session check.
- A child-only publish no longer re-running the root pipeline.
- Sharing rendered lines instead of copying them.
- Typed props or components of any kind.

## User Stories

- **US-1 (must)** As a Miso user, I want streaming that does not change the Session to cost nothing.
  - Given a Session, when `update` runs a closure that changes nothing, then nothing is published, no UI step runs and the saver is not woken.
  - Given tool-call argument deltas under the limit, then each delta publishes nothing.
  - Given a closure that returns `Err` having changed nothing, then nothing is published.
- **US-2 (must)** As a developer, I want every mutator that rejects or ignores its input to leave the Session pointer-identical, so `Session::same` is a reliable no-op test.
  - Given a duplicate id, a wrong lifecycle, an already settled delegation, an absent key, a duplicate rule or an unchanged model, then every field is still pointer-equal to its previous value.
- **US-3 (must)** As a Miso user, I want the file on disk to hold the latest published state.
  - Given any writer (background loop, `flush`, `Drop`, `begin_new_session`), when it takes the lock, then it writes the latest published Session if it differs from the last saved one.
  - Given a cancelled child launch, then its Cancelled outcome is applied through `update` and saved by the normal saver path.
- **US-4 (must)** As a developer, I want change detection to come from the data, so there is no counter to rewind, collide or forget.
  - `LiveState` has no `revision`; the child forwarder and the UI gate use `Same::same`.
  - Replacing the whole Session (`/clear`, `put_child`) cannot skip a real change.
- **US-5 (must)** As a Miso user, I want `Interrupted` to stay on screen after Ctrl-C until the Agent publishes a real change.
  - Given I press Ctrl-C, when the Agent publishes nothing or an unchanged Session, then the turn summary still shows Interrupted.
  - Narrowed: real changes published while a cancel drains still clear `Interrupted` here (flicker). miso-n7i6 T5 owns that fix.
- **US-6 (should)** As a developer, I want the docs to describe sameness, not revision (session-shared-state design.md and ADR-0011).

## Constraints

- The stored format `miso-session-v4` does not change: `revision` was `#[serde(skip)]`.
- `Command`, `SessionView` and the `update` signature do not change.
- ADR-0011 holds: saving stays best effort, a background loop writes one record at a time, `Drop` saves, no fsync.
- imbl is 7.0.2. `Vector::ptr_eq` is false for small inline vectors (about six items or fewer) unless they are the same allocation; `HashMap::ptr_eq` exists.
- Pointer equality may report "different" for equal values (cost: one extra publish) but must never report "same" for different values.

## Context

### Research

| Concern | Existing solution | Decision | Current requirement |
|---|---|---|---|
| Change signal to the UI | `LiveState.revision` bumped in every `update` (`live_session.rs:167-173`, `types/live.rs:97`); UI gate on `(id, revision)` (`ui/realm/model.rs:1084-1088`) | delete | No-op updates must trigger no UI work |
| No-op detection | none: `update` always bumps, publishes to two watches and wakes the saver | modify | No-op `update` is O(1) and silent |
| Session sameness | `durable_eq` compares durable parts by value and `Arc::ptr_eq` (`types/mod.rs:612-637`) | new `Same` trait, `Session::same` | `update`, forwarder and UI gate need one whole-Session check |
| Sameness helpers for imbl | none; `Vector::ptr_eq` and `HashMap::ptr_eq` are unused | new crate-root `src/identity.rs` | `Same` needs a small-vector fallback and must be reachable from the Agent without importing the UI |
| Pointer-preserving mutators | about 25 mutators call `Arc::make_mut` before validating: everything through `last_assistant_turn_mut`, `provider_tool_item_mut` and `user_turn_mut`; `settle_delegation`, `replace_todos`, `add_shell_rules`, `set_model`/`replace_settings`; imbl `retain`/`remove` in `acknowledge_restorations`, `prune_*`, `put_child`, `fail_child` | modify | A no-op closure leaves every field pointer-identical |
| Mutators that already check first | `withdraw_asked_questions`, `update_turns_where`, `import_child_result`, `remove_shell_rule`, `set_mode`, `reject_user_turn` | reuse | None |
| Streaming no-ops | `ReasoningTextDelta`, `ToolCallArgumentsDelta` run `accept_submitting_turn_on_first_provider_event`, which is read-only after the first event, then publish (`loop_task.rs:2353-2384`) | reuse | Fixed by a silent no-op `update` |
| Saver dirty check | `durable_eq` plus `saved_revision` guard (`live_session/saver.rs:57-94`) | modify | Never write a stale Session |
| Direct write | `LiveSession::persist` writes an unpublished Session tagged with the current revision (`live_session.rs:189-194`); one production caller (`subagents.rs:498`) | delete | Close the stale-write hole |
| Cancelled launch | `subagents.rs:491-507` settles a local copy and persists it | modify | Settle through `update` |
| Child forwarder | `wait_for(revision != forwarded)` (`subagents.rs:527-533`) | modify | No dependence on child revisions (F11) |
| UI turn summary | recomputed on every bump, drops `Interrupted` (`model.rs:1089`, `:3015`) | reuse | Fixed by the sameness gate |
| Revision-based tests | `update_bumps_revision_once_per_call`, `each_streamed_delta_is_published_once`, `SEEN_REVISION` in `tests/agent_loop/common.rs`, `snapshot_applications` (`model.rs:441`), no-op republish tests (`republish_unrelated` at `model/tests.rs:9878` and its callers, e.g. `a_published_failure_stays_shown_when_the_revision_moves`) | modify | Assert observable effects |

### Gotchas

- `update` publishes today when its closure returns `Err` after a partial mutation. With `Same`, a partial mutation is still a change and still publishes; only a true no-op is silent.
- `fail_child` and `put_child` change `children`, which `Same` compares recursively; a child replaced by an equal-but-reallocated Session counts as a change (an extra publish, not a lost one).
- The design.md of session-shared-state mentions revision at lines 48, 194, 235 and 251. ADR-0011 and the CONTEXT.md files do not.
- Review findings F5 (no-op publishes), F11 (child revision rewind) and F23 (revision parts) are cited by the epic but are not written down in `docs/`; this design restates what each covers and does not depend on their text.

## Terminology

Change detection is described as **Session sameness**: two Sessions are the same when `Same::same` finds every field pointer-equal (small values by `==`). "Identity" stays the Session's `id`. "Revision" is retired. No term is added to a CONTEXT.md glossary. The rule, rejected options and consequences are recorded in ADR-0012.

## Architecture

**Sameness helpers** (`src/identity.rs`, new, declared in `lib.rs`; crate root so the Agent depends on `crate::identity` and never on `crate::ui`, per ADR-0008):
- `trait Same { fn same(&self, other: &Self) -> bool }`, with impls for `Arc<T>` (`Arc::ptr_eq`), `Option`, tuples, and scalars and strings (`==`).
- `same_vec_by(a, b, eq)`: true when `Vector::ptr_eq`, or both are inline-sized with equal length and every pair satisfies `eq`.
- `same_map(a, b)`: true when `HashMap::ptr_eq` or both are empty.

**Session sameness** (`types/mod.rs`, `types/live.rs`): `Session`, `LiveState` and `SessionKind` implement `Same`. Each impl destructures its struct exhaustively with no `..`. `id`, `accumulation`, `preparation_epoch`, `settings.reasoning_effort`, `settings.model` (a `ModelId`: a provider and a short string) and a root's `shell` rules and stored Model ID are compared by value (rules are bounded at 256 of 512 bytes, and `add_shell_rules` keeps the old value when nothing is added); `turns`, `todos`, `pending_restorations`, `tool_progress`, `prompt_failures`, `preparation_failures`, `mode`, `submission` and `error` by pointer; `children` recurse. ADR-0012 records the rule: a Session changes only by copy-on-write, a no-op mutator never calls `make_mut`, and `Same` may say "changed" for equal values but never "same" for different ones.

**Store** (`LiveSession::update`): clone the Session (no copy-on-write cost, since the watch already holds a clone; the clone shares every `Arc` and imbl node, and copies only the `ModelId` strings, two short allocations: `settings.model` and a root's stored Model ID), run the closure, then publish and notify the saver only when `!before.same(&self.session)`.

**Mutators** (`types/mod.rs`, `live.rs`, `assistant_turn.rs`, `shell_permissions.rs`): look up immutably, validate, then `make_mut`. Guard imbl `retain` with `any` and `remove` with `contains_key`. Setters compare before they write.

**Saver** (`live_session/saver.rs`):
- Delete `saved_revision`.
- Every writer (loop, `flush`, `Drop`, `begin_new_session`) takes the lock, then calls `write_latest`, which reads the latest published Session itself and writes it if it differs durably from the last saved one. A queued write that wakes late reads the newest value, so it cannot write a stale one.
- The dirty check stays `durable_eq`, with pointer-first comparisons: `kind`, `todos` and `pending_restorations` use `Same` / `same_vec_by` (pointer first, `==` fallback). The streaming-turn walk is kept, so a text delta that is not yet durable does not trigger a write: 40 text deltas produce exactly one write. `durable_snapshot` still decides what is written.
- A turnless root is never written as a new record, but its existing record may be overwritten to hold Pending Restorations until the UI acknowledges them, then removed. Reading only the latest Session can skip the Materializing state, which would otherwise leave a stale Pending turn on disk.
- `Saved` owns the saver's private feed receiver. `write_latest(&mut self)` takes no argument, so a stale value cannot be passed in. `begin_new_session` sends the fresh Session to the feed while still holding the saver lock. The first child write uses a private `write(&first)`, and `mark_saved(&first)` replaces `abandon(revision)`.

**Cancelled launch** (`subagents.rs`): `live.update(|s| s.settle_delegation(Cancelled))`, return the settled Session, and drop `live` inside `spawn_blocking`, so the record is on disk before the root imports the result and no disk I/O runs on the async thread. A write failure is logged, not returned, so the outcome is Cancelled where it used to be Failed; this matches ADR-0011. `LiveSession::persist` is deleted. Test fixtures seed records through the store (`SessionStore::write`; integration tests reuse `tests/agent_loop/common.rs::stored_record`), not through `LiveSession`.

**Child forwarder** (`subagents.rs`): keep the last forwarded Session and wait with `view.wait_for(|s| !s.same(&forwarded))`.

**UI gate** (`model.rs:1084`): `latest_session.same(&session)` replaces the id-and-revision check. `snapshot_applications` is deleted.

**Where things live.** Business logic is in the pure types (mutators, `Same`). IO is in the saver. The external seam is unchanged: `Command` in, `SessionView` out. Tests go through `LiveSession` (was it published, what is on disk) and the UI harness (turn summary, composer), never private fields.

## API Design

No change to the Agent/UI protocol. Added in `src/identity.rs`: `pub trait Same` and its impls (doc-commented `pub`), plus `pub(crate)` `same_vec_by` and `same_map`. `Session`, `LiveState` and `SessionKind` implement `Same`; the impls are `pub` because `tests/agent_loop/common.rs`, an integration test using `miso::...`, compares Sessions with it. Removed: `LiveState::{revision, bump_revision}`, `LiveSession::persist`. `Command`, `SessionView::{observe, wait_for}` and the `update` signature are unchanged; `update` publishes conditionally.

## Data Model

None. The persisted record `miso-session-v4` is unchanged because `revision` was never serialized. The saver's `Saved` loses `saved_revision`.

## Testing

- `update` with a no-op closure: no publish, no saver write (`LiveSession` test through `observe` and the store).
- A mutator sweep: each rejecting mutator leaves `same` true (one table-driven test).
- Argument deltas under the limit publish nothing (`loop_task` test replaces `each_streamed_delta_is_published_once` for that case).
- Saver: a late queued write never replaces a newer published Session; live-only changes (tool progress, mode, child) do not write; 40 text deltas produce exactly one write (`text_delta_publishes_do_not_write`); `begin_new_session`, `Drop` and `flush` write the latest. Fixtures are seeded through the store.
- Cancelled launch: the record on disk holds the Cancelled outcome before the receipt resolves.
- UI: an unchanged Session runs no sync step (observable through the harness, not a counter); Ctrl-C `Interrupted` survives a no-op publish and clears on the next real change. The no-op republish tests (`republish_unrelated` in `model/tests.rs` and its callers) publish a real, unrelated change instead. The two `snapshot_applications` tests (`a_frame_with_an_unchanged_revision_does_not_apply_the_session_again`, `the_prompt_panel_stays_armed_across_frames_when_the_session_is_unchanged`) are rewritten as `a_frame_with_an_unchanged_session_runs_no_sync_step` and keep the second name; miso-n7i6 references both.
- `tests/agent_loop/common.rs`: `SEEN_REVISION` becomes a last-seen Session compared with `Same::same`.

## Trade-offs

- **Chosen: pointer diff in `update`.** No new concepts; a mutator that misses its check costs one extra publish, never a skipped change.
- **Rejected: mutators return a `Changed` flag.** Every call site must thread it, and a forgotten flag hides a real change.
- **Rejected: a dirty counter that bumps only on change.** It reintroduces the revision and still depends on mutators reporting honestly.
- **Known limitations.**
  - A child-only publish still runs the whole root UI pipeline (miso-n7i6).
  - Real Session changes published while a cancel drains still clear `Interrupted`; miso-n7i6 T5 owns that fix.
  - The dirty check keeps a `==` fallback for small `todos` and `pending_restorations` and the streaming-turn walk; both are bounded.
  - Small inline vectors compare by `==`, which is cheap but not O(1) in principle.
  - `ModelId` holds a `Box<str>`, so every Session clone, including the one `update` takes, allocates two short strings. Making `ModelId` share its string (for example `Arc<str>`) would restore a pointer-only clone; tracked as a follow-up.
  - A kill -9 loses the unsaved tail, as already accepted in ADR-0011.

## Open Questions

None.
