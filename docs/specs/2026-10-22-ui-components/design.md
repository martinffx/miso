# Stores, React-style components and a frame tick

Epic: miso-n7i6. Built on `src/identity.rs` (`Same`, `same_vec_by`, `same_map`, `impl Same for Session`) from miso-m3hv. Follow-up: miso-xrq5 (extract the generic layer as a crate; also PromptFrame, PickerList and `tui-realm-stdlib`). tuirealm 4.1.0, ratatui 0.30.2.

**Revision history.** The first iteration (T1-T13, built) replaced polling with event-driven typed lazy views ([ADR-0013](../../adr/0013-lazy-typed-views-over-the-published-session.md)). A second iteration (T14, T16-T19, [ADR-0014](../../adr/0014-elm-architecture-for-ui-components.md), Proposed) put each component's state in the Model and made drawing report back. This revision, written 2026-10-30 after a design grill with the owner and settled on 2026-10-31, replaces the second iteration and part of the first: components are React-style (tuirealm's own grain), shared state lives in stores, and the UI renders on a frame tick. Effects are not a primitive: a frame runs ordered, named steps, each idempotent by its own cursor.

## Problem

After T1-T19 a change travels through five places: `on_session_changed` copies Session slices into Model fields behind `SessionDelta` guards; `sync_views` pushes typed props with `set_props`; each view keeps derived state; a `DrawReport` carries facts back from the draw; and `apply_drawn` may force a second draw. `on_session_changed` is a long imperative reconcile, `model.rs` is still the hub for every view's state, and the Elm "draw never changes State" rule (ADR-0014) forced the report machinery because a scroll extent is only known at draw time.

tuirealm is React-style: retained components with local state, data in through attributes, events out through `on`. The Elm convention fought that grain. The Session is already an immutable value shared by pointer, and ratatui already diffs buffers, so a draw is cheap and the machinery that avoids or schedules draws is not needed.

## Scope

**In scope**
- `AgentStore`: the UI's one seam to the Agent (read the latest Session, dispatch a `Command`, record that the Agent is gone), in `src/ui/store/agent.rs`, built in `MisoApp` from the Agent's `SessionView` and command sink.
- `UiStore`: a concrete reducer for UI state the root layout and several components share. `Memo` in the generic layer.
- Every view becomes a tuirealm component that owns local state, selects from the stores in its own `view(frame, area)`, and handles its own events.
- A frame tick (about 16 ms) as the draw clock and a frame of ordered, named steps; a derived `Screen` that decides which components are viewed and who has focus.
- Delete the sync/props/report machinery listed under Delete.

**Out of scope**
- Extracting the crate, `PromptFrame`, `PickerList`, `tui-realm-stdlib` (miso-xrq5).
- A `ConfigStore` and a generic `Store<S, A>`: the theme is the only config field and a generic store needs two consumers. Add them when a second `miso.toml` field arrives.
- Hiding the composer while a prompt shows (a follow-up bead, filed in T36).
- Any visual change; replacing `tui-realm-textarea`; any Agent-side change (the Agent only swaps the Session root, as today).

## User Stories

- **US-1 (must)** As a Miso user, I want unchanged data to cost nothing. A `Memo` whose deps are `Same` does no work, and the frame's session steps run only when the root pointer is not `Same`; a child-only publish does not recompute the root stream section.
- **US-2 (must)** As a developer, I want typed access to shared state. No `Attribute::Custom` key and no JSON cross from the Model to a component; components call selectors over typed store state.
- **US-3 (must)** As a Miso user, I want long sessions to stay responsive. Unchanged turns copy no rendered lines (`Arc`-shared turn lines, built in T3).
- **US-4 (must)** As a Miso user, I want the UI to look and behave as before. Existing frame and scrollback assertions pass; tests that pin the report mechanism are rewritten as behaviour tests.
- **US-5 (must)** As a developer, I want a generic layer with no miso imports: `Same` and `Memo` and `ScrollList` import only `crate::identity`.
- **US-6 (should)** As a developer, I want `model.rs` to shrink: no sync phase, no reconcile function, no per-view state.
- **US-7 (must)** As a Miso user, I want a change on screen within one frame. This replaces the first iteration's "an idle Miso does not wake 60 times a second": the idle cost of the frame tick is accepted on the premise that draws are cheap.

## Constraints

- ADR-0011: only the Agent writes the Session. ADR-0012: `Same` by pointer, a false "changed" is a wasted recompute, a false "same" must never occur. ADR-0009: inline viewport and scrollback unchanged. ADR-0003: parse at the boundary, test at the edges, make impossible states impossible.
- ADR-0007: no new layer unless it earns its place; the stores are small and pull-based.
- ADR-0008: the UI reaches the Agent only through `SessionView` and the `Command` sink. Nothing is added in `src/agent/`.
- tuirealm 4.1.0: `Component::view(&mut self, frame, area)` has a fixed signature; components are `'static`; `Application::tick` forwards each event of a batch to the focused component before returning, so a batch routes later events by stale focus; the input listener delivers at most `max_poll` events per interval.

## Architecture

```
MisoApp                      wires the parts
  MisoAgent                  owns the Session; swaps the shared immutable root; sends no message
  AgentStore(MisoAgent)      { view: SessionView, sink: Sender<Command> }   src/ui/store/agent.rs
  MisoUi(AgentStore)         tuirealm components + UiStore                  src/ui/store/ui.rs
```

### The frame loop

`tick_interval` (about 16 ms) is the frame clock. `app.tick(BlockCollectUpTo(1))` blocks on the listener channel and returns one event; queued events are returned one per call, in arrival order, each handled fully before the next is read. Only the frame `Tick` draws, so every event queued before it is handled first. Key handlers between frames read the frame's root. Per frame, in order:

1. Read the terminal size and dispatch `Resized` to the UiStore.
2. Drain the background channel (git probe and file-search results).
3. Agent closed: poll `SessionView::is_closed`; `agent_disconnected` is idempotent.
4. Read the AgentStore's root pointer once; every selector in this frame uses it. If it is not `Same` as the last frame's, run steps 5-13, else skip to 14.
5. Settle the awaited submission (history, composer clear if the text still equals the draft, pickers and permissions, Exit, failure notice). Consuming `awaiting` is the cursor.
6. Restorations, after settlement (`flush_restorations` waits for it). Cursor: `inserted_restorations`.
7. Prompt failures. Cursor: the handled failure pointers.
8. Live error and `pending_model`. Cursor: `handled_error`.
9. Hold release. Once released the ordinal is `None` for good.
10. Observe the prompt queue and record prompt arrival (sets `prompt_focused`, collapses the checklist on a new approval). Keyed by head identity.
11. Observe agents (launch order, delivery).
12. Git probe on a change of the `last_shown` turn summary.
13. Scrollback commit. Cursor: the committed line count, keyed by session id.
14. Derive focus from `Screen`; call `app.active(top)` if it changed.
15. Lay out from the stores; call `app.view(id, frame, area)` for each visible `Id`.
16. ratatui diffs the buffer and writes the changed cells.

After every handled event (not only per frame) focus is re-derived, so a later key never routes to stale focus. This removes the 8-event batch and the re-forwarding code (`model.rs` ~1968, ~2059). Stacked `Tick`s from a backlog give cheap no-change frames; the loop may drop a `Tick` while another is queued. The input listener's `max_poll` (8 per 16 ms) is unchanged; raise it only if paste lag appears.

**Animation.** One phase function, `elapsed / 250 ms` against the `Clock`, replaces `status_tick` at all five sites (activity row, inspector, agent blocks, the flush on exit, the thinking tick), so a reasoning turn re-plans the stream at most 4 times a second. The cursor flips every 500 ms as today. The prompt dwell is unchanged (300 ms against `Clock`). The Composer takes the `Clock`; tests default to a frozen `FakeClock`.

### Components

A component is a tuirealm component. It owns its local state (`useState`), selects from the stores in `view`, keeps expensive derived values in a `Memo`, and in `on(event)` interprets the event, changes its own state or dispatches to a store, and returns `None`. State that the root layout needs (checklist expanded, prompt rows, active picker, `prompt_focused`) is lifted into the UiStore; internal state (scroll) stays local. A draw may clamp what it shows and update its own state; it writes nothing else.

The mounts: Approval, Question, Permissions and AgentInspector are real components that own their state, draw themselves and handle their own keys; `PromptKeys`, `PermissionsKeys` and the second `GlobalEvents` mount go. `GlobalEvents` stays, with no local state: its `on()` dispatches Quit, ExitConfirm and Resized to the UiStore.

### Stores

| store | state | `dispatch` |
|---|---|---|
| **AgentStore** (agent seam) | `{ session, error }`; one root pointer per frame | `dispatch(Command)` tries to send. If the Agent is gone the returned state carries the error and a selector shows it, replacing `send_agent_command_or_error` and its `TurnSummary::Error` write. Callers that must keep a draft (`decide`, `interrupt`) read that error. |
| **UiStore** | `quit`, `permissions_open`, `inspecting`, `prompt_focused`, layout facts, terminal size, and the history-dependent state of the frame steps (prompt queue order and marks, agent views, hold, `turn_override`, acknowledgement cursors) | pure reducer `fn(state, action) -> state` |

`AgentStore` is its own type (the Session is swapped by the Agent, not reduced); `UiStore` is a concrete reducer. The name is not "Session Store": that term already means durable storage (root `CONTEXT.md`, `src/session_store.rs`). Selectors are pure `fn(&StoreState) -> T`, owned by no component. A shared store handle is cheap to clone and is held by each component; the harness builds the stores and injects a fake `AgentStore` with no Agent.

### Screen and focus

`screen(session, ui) -> Screen { base, prompt, keys }` is derived, never stored. `base` is the root layout, a Viewed Agent's inspector, or the permissions panel; `prompt` is at most one prompt band. Today's layout stays: the band above the composer, a bottom band over the permissions panel, and the full frame when a squeezed approval has focus. A question over an open permissions panel is one Screen. `keys` names who receives keys, and reads a stored `prompt_focused` flag, set when a prompt arrives over an empty, idle composer with no picker open, on Ctrl-O, and when a key types through to the composer. It is not recomputed each frame, so deleting the draft while a prompt waits leaves focus on the composer. What counts as pending includes the prompt queue's sent and rejected marks. An inspector whose child is gone derives to the root.

### Primitives (generic layer, `src/ui/component`, imports only `crate::identity`)

- `Memo<D: Same, T>` (`useMemo`): `get(deps, compute)` recomputes only when `deps` are not `Same`.
- `Same`, `same_vec`, `same_vec_by`, `ScrollList`: unchanged.

There is no effect primitive. A frame's session steps are plain functions on the root, in the order above.

### Derived state and named steps

History-dependent state is not derivable: `PromptQueue::observe` orders sessions by when each first waited; `AgentViews::sync` assigns launch order, never removes a child and keeps delivery across compaction; the hold releases for good; prompt focus is decided when a prompt arrives. Each is reducer state in the UiStore, advanced once per new root by its named step. Only the read side is a `Memo`: the prompt head, agent blocks, picker rows.

The turn summary is derived from the Session and the hold, plus `turn_override { summary, inputs }`: a summary the UI wrote (Interrupted, Idle on submit, a closed-channel error, a failure notice) applies while the turn-inputs slice equals the one captured with it. This keeps "last writer wins until the inputs change". The git probe moves with the summary: it fires when `last_shown` goes from active to settled. Reset keys (session id, todos, `AppliedPrompt`) compare with `PartialEq`, never `Same`, because a false "changed" there visibly loses scroll, selection or the dwell. Per-session UI state is held as `{ session_id, state }`; the scrollback cursor and Question drafts are keyed by session id, replacing `reset_for_new_session`.

### Delete

`View`, `Component<V>`, `set_props`, `sync_views`, `sync_inspector`; `DrawReport`, `UiMsg::Drawn`, `apply_drawn`, the second draw, `drawn_todo_height`, `root_layout_drawn`, `inspector_max_scroll`; `WatchPort`, `AppEvent::{SessionChanged, AgentClosed, BackgroundReady}`, `UiMsg::SessionChanged`, the Background wake port and the `BackgroundSender` notify; `on_session_changed`, `SessionDelta`, `reset_for_new_session`, `derive_turn`, `show_live_error`; the 8-event batch and its re-forwarding hacks; `send_agent_command_or_error`; the five `terminal.size()` reads (fallbacks 24, 80, 0 and (24, 24)); `PromptKeys`, `PermissionsKeys`; ADR-0014's "no React-style state in views" and "draw never changes State" rules. `UiMsg` and `Model::update` shrink to loop wiring and quit.

### Keep

3f2d4ca (the hold ordinal), the blocking `app.tick`, `Arc`-shared turn lines, `ChecklistState` and `InspectorState` as local state, `ScrollList`, enums for closed states, the `UiHarness`/`FakeTerminal` behaviour tests.

### Migration (forward, `make test` green at every step, no history rewrite)

1. `AgentStore`: bundle view and sink; dispatch returns the state with the error. Behaviour-preserving.
2. `UiStore`; size per frame replaces the `terminal.size()` reads.
3. Checklist first: local scroll, `expanded` in the UiStore, a `Memo` for wrapped rows.
4. Inspector; then delete `DrawReport`, `Drawn` and the second draw.
5. Stateless views: status bar, mode line, activity, stream, agent blocks.
6. Permissions and prompts as components; `screen()`; derived focus.
7. Frame clock and the shared animation phase (deletes nothing).
8. Frame-driven loop: today's `on_session_changed` body runs as one named step gated on the root; delete `WatchPort`, `SessionChanged` and the wake.
9. Split that step into the named steps above, with their cursors; delete `on_session_changed` and `SessionDelta`.

Steps 7-8 deliver US-7 and the deletions; step 9 serves US-6 (should) and is the part to cut if the budget runs out.

## Gotchas

- Selectors run every frame and must be O(1) (clone `Arc`s or imbl roots); scans go inside a `Memo` keyed on the relevant slice.
- Ctrl-C's `Interrupted` is UI-owned state (`Model::interrupt`). The Model holds it as a hold ordinal (`Option<usize>`): the position among assistant turns of the open assistant turn at Ctrl-C, or the assistant-turn count when none is open. It is held while the derived turn is active and the assistant turn at that ordinal is absent or still Streaming or AwaitingToolResponse; once that turn settles (or the derived turn goes idle) it is released, as it is by a new submit or a new Session id. Release is permanent: a later open turn at the same ordinal shows the spinner. After Ctrl-C the Agent keeps draining the cancelled stream and may publish deltas on the open turn; those do not clear the hold. A steering reply that starts after the cancelled turn settles shows the spinner and its end probes git. Cancel promotes a queued steering turn at once, so `[User Done, Assistant Interrupted, User Submitting]` must not stay held.
- Known residual race (recorded, not verified): Ctrl-C is handled while `latest_session` still shows A0 open but the Agent has already finished A0 and is streaming A1; hold ordinal 0 then releases when the UI sees A0 Finalized, and the spinner shows during the cancelled A1 drain. Also recorded, not verified: on idle Cancel with an active materialization the Agent allows a startup call when a Ready user turn exists (`src/agent/loop_task.rs` ~2349-2354, ~3019-3025), so the reply that starts can sit at the held ordinal and show Interrupted until it settles.
- The inspector and the child viewports project at different widths. Each child's viewport keeps its own turn cache; the inspector shows one child at a time and clears its cache only on a theme change.
- Prompt arming has a dwell: a prompt must have been on screen before it accepts keys. Today arming happens in the draw (miso-tksp). Under local-state components it is ordinary component state advanced by its own draw; the dwell stays 300 ms against `Clock`, not a frame count.
- `AgentInspector` no longer shares a handler with `GlobalEvents`; handlers must still be idempotent where a user event is subscribed by more than one mount.
- Mode (`Command::SetMode`) is Session state, not config.
- The queue order is first-waited order: a root that starts waiting after a child must not take over the child's prompt mid-answer.
- `flush_restorations` returns early while a submission is awaited, so restorations run after settlement within the same frame, not before.

## Terminology

"Component", "Props", "Store", "Agent Store", "Selector" and "Screen" are defined in `src/ui/CONTEXT.md`. **View** is retired. **Session Store** keeps its root meaning, durable storage. A **Session View** remains the Agent's unrendered read access, wrapped by the Agent Store.

## Testing

- `Memo`: recomputes on changed deps, not on `Same` deps. `AgentStore`: `select` reads one root per frame; `dispatch` reaches the sink; a closed sink yields the error in the returned state.
- Components through `UiHarness` with injected stores and a frozen `FakeClock`: store state in, buffer text out; keys in, state and commands out.
- Event ordering: a burst such as `[PromptKey, publish, PromptKey]` is handled in order with focus re-derived between events; the publish is the next frame's root.
- Idle and streaming runs: draws per second match the frame rate; a reasoning turn re-plans at most 4 times a second; measure CPU once.
- New behaviour tests: a root that starts waiting after a child leaves the child's prompt shown; deleting the draft while a prompt waits leaves focus on the composer; after the hold is released a later turn at the same ordinal shows the spinner; Ctrl-C over a live error shows Interrupted until the turn inputs change; a root compaction keeps prompt order and delivered outcomes; `/clear` then streaming commits to scrollback; Question drafts do not survive a new session.
- The tests that pin the report mechanism (`model/tests.rs` ~3283, 3305, 3329, 3348, 1123) become behaviour tests; the hold tests and the screen/focus tests (~2727-2785, 7496, 9826, child prompts, keys and drafts, checklist) stay. Tests that read `model.turn` (about 47) move to the derived summary.

## Trade-offs

- **Chosen: React-style components + pull-based stores + frame tick + named frame steps.** It follows tuirealm's grain and the owner's premise: immutable pointer-equal data and ratatui's buffer diff make draws cheap, so nothing needs to avoid or schedule them.
- **Reverses part of ADR-0013:** "the loop blocks between events, nothing polls" becomes a frame tick; `WatchPort` goes. ADR-0013's `Same`-gated change detection and typed access stand.
- **Supersedes ADR-0014:** its Elm state-in-Model rules and the draw report are dropped.
- **Rejected: a `use_effect` primitive.** Most of what it would run is history-dependent and not derivable, and a generic primitive hides the order that the steps make explicit.
- **Rejected: deriving everything with `Memo`.** Queue order, launch order, delivery, the hold and arrival focus depend on earlier observations.
- **Rejected: a zustand-style store with per-selector subscriptions.** ADR-0013's reason stands; this store is pull-based with one root pointer per frame and no subscriptions.
- **Rejected: tuirealm attributes or `PropPayload::Any`.** Untyped, boxed on every push.
- **Rejected: caching rendered buffers.** Copying a buffer costs about as much as drawing it.
- **Known costs.** Idle CPU at the frame rate. Component handlers are no longer pure; state changes in `on`, in the frame steps, and in a component's own draw. Layout depends on state lifted into the UiStore.
