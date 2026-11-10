# Stores, React-style components and a frame tick

Epic: miso-n7i6. Built on `src/identity.rs` (`Same`, `same_vec_by`, `same_map`, `impl Same for Session`) from miso-m3hv. Follow-up: miso-xrq5 (extract the generic layer as a crate; also PromptFrame, PickerList and `tui-realm-stdlib`). tuirealm 4.1.0, ratatui 0.30.2.

**Revision history.** The first iteration (T1-T13, built) replaced polling with event-driven typed lazy views ([ADR-0013](../../adr/0013-lazy-typed-views-over-the-published-session.md)). A second iteration (T14, T16-T19) put each component's state in the Model and made drawing report back; it was never merged. This revision, written 2026-10-30 after a design grill with the owner and settled on 2026-10-31, replaces the second iteration and part of the first ([ADR-0014](../../adr/0014-react-style-components-stores-and-a-frame-tick.md), Accepted): components are React-style (tuirealm's own grain), shared state lives in stores, and the UI renders on a frame tick. Effects are not a primitive: a frame runs ordered, named steps, each idempotent by its own cursor.

## Problem

After T1-T19 a change travelled through five places: a long reconcile function copied Session slices into Model fields behind per-slice guards; a props pusher handed typed props to the views; each view kept derived state; a draw report carried facts back from the draw; and a handler for that report could force a second draw. The reconcile was a long imperative function, `model.rs` was still the hub for every view's state, and the Elm "draw never changes State" rule of the earlier ADR-0014 draft forced the report machinery because a scroll extent is only known at draw time.

tuirealm is React-style: retained components with local state, data in through attributes, events out through `on`. The Elm convention fought that grain. The Session is already an immutable value shared by pointer, and ratatui already diffs buffers, so a draw costs little CPU and the machinery that avoids or schedules draws is not needed.

## Scope

**In scope**
- `AgentStore`: the UI's one seam to the Agent (read the latest Session, dispatch a `Command`, record that the Agent is gone), in `src/ui/store/agent.rs`, built in `MisoApp` from the Agent's `SessionView` and command sink.
- `UiStore`: a concrete reducer for UI state the root layout and several components share. `Memo` in the generic layer.
- Every view becomes a tuirealm component that owns local state, selects from the stores in its own `view(frame, area)`, and handles its own events.
- A frame tick (about 16 ms) as the draw clock and a frame of ordered, named steps; a derived `Screen` that decides which components are viewed and who has focus.
- Delete the sync/props/report machinery listed under Deleted.

As built, three things differ from the first draft of this design and are recorded below: `AgentViews`, the stream and the prompts stay Model-owned `Shared` values; `UiMsg` and `Model::update` are not fully shrunk to loop wiring (open decisions); and the Agent-closed read moved after the frame's first steps.

**Out of scope**
- Extracting the crate, `PromptFrame`, `PickerList`, `tui-realm-stdlib` (miso-xrq5).
- A `ConfigStore` and a generic `Store<S, A>`: the theme is the only config field and a generic store needs two consumers. Add them when a second `miso.toml` field arrives.
- Hiding the composer while a prompt shows (one shared slot, a Ctrl-O hint): a follow-up bead, filed in T36.
- Any visual change; replacing `tui-realm-textarea`; any Agent-side change (the Agent only swaps the Session root, as today).

## User Stories

- **US-1 (must)** As a Miso user, I want unchanged data to cost nothing. A `Memo` whose deps are `Same` does no work, and the frame's session steps run only when the root pointer is not `Same`; a child-only publish does not recompute the root stream section.
- **US-2 (must)** As a developer, I want typed access to shared state. No `Attribute::Custom` key and no JSON cross from the Model to a component; components call selectors over typed store state.
- **US-3 (must)** As a Miso user, I want long sessions to stay responsive. Unchanged turns copy no rendered lines (`Arc`-shared turn lines, built in T3).
- **US-4 (must)** As a Miso user, I want the UI to look and behave as before. Existing frame and scrollback assertions pass; tests that pin the report mechanism are rewritten as behaviour tests.
- **US-5 (must)** As a developer, I want a generic layer with no miso imports: `Same` and `Memo` and `ScrollList` import only `crate::identity`.
- **US-6 (should)** As a developer, I want `model.rs` to shrink: no sync phase, no reconcile function, no per-view state.
- **US-7 (must)** As a Miso user, I want a change on screen within one frame. This replaces the first iteration's "an idle Miso does not wake 60 times a second": the idle cost of the frame tick is accepted: about 60 wakes a second, each draw writing about 25 bytes (SGR reset, cursor hide) and flushing the tty even when no cell changed (main: about 4 writes a second). Skipping identical frames is miso-n7i6.47.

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

`tick_interval` (16 ms, `FRAME_INTERVAL`) is the frame clock. `app.tick(BlockCollectUpTo(1))` blocks on the listener channel and returns one event; queued events are returned one per call, in arrival order, each handled fully before the next is read, and focus is re-derived after each. Only the frame `Tick` draws (`frame_or_wake`), so every event queued before it is handled first. A `Tick` that arrives within a quarter interval of the end of the last drawn frame is merged into it and does not draw (`tick_frame_due`), so Ticks stacked behind a slow frame drain at dispatch speed. Key handlers between frames see the previous frame's root; a keypress or a publish shows up to one frame later. `Model::begin_frame` runs, in order:

1. Read the terminal size and dispatch `Resized` to the UiStore.
2. Drain the background channel (git probe and file-search results).
3. `observe_agent`: read whether the Agent is closed first, then `observe_session`, then `on_agent_closed` if it was closed, then `probe_when_work_ends`, then `sync_focus`. The closed flag is read before the Session is pinned so an outcome published just before the close still settles its submission (this keeps the publish-before-close semantics of the code before the change; an earlier draft of this list put Agent closed first).

`observe_session` pins the AgentStore's root once (`pin_root`), returns if it is `Same` as the last frame's, and otherwise runs named steps, each with its own cursor in `StepCursors` (`src/ui/store/cursors.rs`): new-session reset, checklist, agents, prompt queue and arrival, picker refresh, then settle the submission, restorations, prompt failures, error and `pending_model`, and hold release. Then `sync` publishes the screen facts, the prompt rows (the prompt is wrapped once per frame, here; the layout reads the published rows) and the footer facts, and plans the stream (`sync_transcript`, which commits newly stable lines to scrollback; it is skipped while an inspector is open), and `view` lays out from the stores, borrows the open picker in place, and draws each visible `Id`. ratatui diffs the buffer, but each draw still writes and flushes the tty (US-7).

The input listener's `max_poll` (8 per 16 ms) is unchanged.

**Animation.** One phase function (`Model::phase`), `elapsed / 250 ms` against the `Clock`, replaces `status_tick`: the activity row, inspector title and thinking title read it, so a reasoning turn re-plans the stream at most 4 times a second. Whether the root has a running reasoning item is a `Memo` on its turns vector (`TickReprojectionMemo` over `SessionTurns`), so an unchanged frame scans no turns. The Composer's cursor blinks every 500 ms against the `Clock`. The prompt dwell is unchanged (300 ms against `Clock`).

### Components

A component is a tuirealm component. It owns its local state (`useState`), selects from the stores in `view`, keeps expensive derived values in a `Memo`, and in `on(event)` interprets the event, changes its own state or dispatches to a store, and returns `None`. State that the root layout needs (checklist expanded, the prompt band with its rows and focus) is lifted into the UiStore; internal state (scroll) stays local. A draw may clamp what it shows and update its own state; it writes nothing else.

The components: Checklist, AgentInspector, StatusBar, ModeLine, ActivityRow, Stream, AgentBlocks, PermissionsPanel (its wrapped lines memoised on its props and width in `PermissionsView`) and the Approval and Question mounts are tuirealm components that own local state and select from the stores in `view`. The per-component key forwarders and the second `GlobalEvents` mount are gone. Components use tuirealm's `NoUserEvent`; there is no custom user event. `GlobalEvents` stays a thin component with no state: it dispatches `Resized` to the UiStore and maps keys and `Tick` to `UiMsg`. There is no Quit or ExitConfirm event source; quit and the exit window stay in the Model.

As built, the Model still holds the stream and the prompts through `Shared` handles, because layout needs their `desired_height`, and mirrors footer, activity and agent-block facts into the UiStore for the components to select. `AgentViews` stays Model-owned.

### Stores

| store | state | `dispatch` |
|---|---|---|
| **AgentStore** (agent seam) | `{ root, error, sent }`; one root pointer per frame (`pin_root`, applied at the start of each applied publish) | `dispatch(Command)` tries to send. If the Agent is gone the returned state carries the error and a selector shows it, replacing `send_agent_command_or_error` and its `TurnSummary::Error` write. Callers that must keep a draft (`decide`, `interrupt`) read that error. |
| **UiStore** | `permissions_open`, `inspecting`, the prompt band (`PromptBand { kind, rows, focused }`), layout facts, terminal size, footer, activity and agent-block facts, the prompt queue and `applied_prompt`, and `TurnState` (override, notice, hold ordinal, acknowledgement cursors) | pure reducer `fn(state, action) -> state` |

`AgentStore` is its own type (the Session is swapped by the Agent, not reduced); `UiStore` is a concrete reducer. The name is not "Session Store": that term already means durable storage (root `CONTEXT.md`, `src/session_store.rs`). A selector is a function from the stores' state to the value a component needs; a scan goes through a `Memo` it is handed (`shown_turn(&AgentStore, &TurnState, &mut SessionTurnMemo)`). Selectors belong to no component. A `Shared<S>` handle is cheap to clone and is held by each component; the harness builds the stores and injects an `AgentStore::detached()` with no Agent. There is no generic `Store<S, A>`, no `ConfigStore` and no effect primitive.

### Screen and focus

`screen(session, ui) -> Screen { base, prompt, keys }` is derived, never stored. `base` is the root layout, a Viewed Agent's inspector, or the permissions panel; `prompt` is at most one prompt band. Today's layout stays: the band above the composer, a bottom band over the permissions panel, and the full frame when a squeezed approval has focus. A question over an open permissions panel is one Screen. `keys` names who receives keys, and reads the band's stored `focused`, set when a prompt arrives over an empty, idle composer with no picker open, on Ctrl-O, and when a key types through to the composer. Dropping the band drops its focus; it is not recomputed each frame, so deleting the draft while a prompt waits leaves focus on the composer. What counts as pending includes the prompt queue's sent and rejected marks. An inspector whose child is gone derives to the root.

### Primitives (generic layer, `src/ui/component`, imports only `crate::identity`)

- `Memo<D: Same, T>` (`useMemo`): `get(deps, compute)` recomputes only when `deps` are not `Same`.
- `Same`, `same_vec`, `same_vec_by`, `ScrollList`: unchanged.

There is no effect primitive. A frame's session steps are plain functions on the root, in the order above.

### Derived state and named steps

History-dependent state is not derivable: `PromptQueue::observe` orders sessions by when each first waited; `AgentViews::sync` assigns launch order, never removes a child and keeps delivery across compaction; the hold releases for good; prompt focus is decided when a prompt arrives. The prompt queue and hold live in the UiStore, advanced once per new root by their named steps. `AgentViews` stays Model-owned, with its hidden and delivered sets copied into the UiStore's `AgentBlocksFacts` (open decision, below).

The turn summary is derived (`shown_turn`, `src/ui/store/turn.rs`): the override the UI wrote (`TurnOverride { summary, inputs }`, Interrupted on Ctrl-C, Idle on submit, a closed-channel error) applies while the turn inputs are unchanged, then the live error, the failure notice, the Interrupted hold, then the Session's own summary. This keeps "last writer wins until the inputs change". The git probe (`probe_when_work_ends`) fires when the shown summary, or the Session's own summary while no interruption is held, goes from active to settled (cursors `last_shown`, `last_own`), which covers work that ends under an error shown over it. Reset keys (session id, todos, `AppliedPrompt`) compare with `PartialEq`, never `Same`, because a false "changed" there visibly loses scroll, selection or the dwell. Per-session UI state is keyed by session id (the scrollback cursor, Question drafts), replacing `reset_for_new_session`; a new Session prunes the Question drafts of earlier Sessions (`forget_other_sessions`).

### Deleted

The `View` trait and its component wrapper, with their props setter, are gone; neither are the draw report, its message and handler, and the second draw; the watch port, the custom user event and its wake variants (components take `NoUserEvent`), the background wake and its sender wrapper (background work holds the channel's `UnboundedSender<UiMsg>`), and the session-changed message; the session-changed reconcile, its delta type, `reset_for_new_session` and `derive_turn`; the 8-event batch and its re-forwarding hacks; `send_agent_command_or_error` (now `AgentStore::dispatch`); the scattered `terminal.size()` reads; the prompt and permissions key forwarders; the earlier ADR-0014 draft's rules.

Not done (open): `UiMsg` and `Model::update` are not shrunk to loop wiring and quit. Only the wake messages went; `UiMsg` still has about 30 component-output variants that `Model::handle` dispatches.

### Kept

The hold ordinal, the blocking `app.tick`, `Arc`-shared turn lines, `ChecklistState` and `InspectorState` as local state, `ScrollList`, enums for closed states, the `UiHarness`/`FakeTerminal` behaviour tests.

### Migration (done, forward, `make test` green at each step)

`AgentStore`, then `UiStore` and a size read per frame; the Checklist and Inspector as components; the stateless views; permissions and prompts as components with a derived `Screen` and focus; the frame clock and shared animation phase; the frame-driven loop (the wake port deleted); then the reconcile function split into the named steps with their cursors (its delta type deleted).

## Open decisions

- **`UiMsg` and `Model::update` shrink** (bead miso-n7i6.43): either amend this design to say only the wake messages go, or schedule a task to move component outputs off `UiMsg`. Not decided here.
- **`AgentViews` location** (bead miso-n7i6.45): move it into the UiStore as reducer state with agent blocks and picker rows as Memos over it, or keep it Model-owned and amend this design. Today hidden and delivered are copied into `AgentBlocksFacts`, so there are two owners; behaviour is correct. The same bead notes `cursors.rs` is not a store and the prompt head is not a `Memo`.

## Gotchas

- Selectors run every frame and must be O(1) (clone `Arc`s or imbl roots); scans go inside a `Memo` keyed on the relevant slice.
- Ctrl-C's `Interrupted` is UI-owned state (`Model::interrupt`). The Model holds it as a hold ordinal (`Option<usize>`): the position among assistant turns of the open assistant turn at Ctrl-C, or the assistant-turn count when none is open. It is held while the derived turn is active and the assistant turn at that ordinal is absent or still Streaming or AwaitingToolResponse; once that turn settles (or the derived turn goes idle) it is released, as it is by a new submit or a new Session id. Release is permanent: a later open turn at the same ordinal shows the spinner. After Ctrl-C the Agent keeps draining the cancelled stream and may publish deltas on the open turn; those do not clear the hold. A steering reply that starts after the cancelled turn settles shows the spinner and its end probes git. Cancel promotes a queued steering turn at once, so `[User Done, Assistant Interrupted, User Submitting]` must not stay held.
- Known residual race (recorded, not verified): Ctrl-C is handled while `latest_session` still shows A0 open but the Agent has already finished A0 and is streaming A1; hold ordinal 0 then releases when the UI sees A0 Finalized, and the spinner shows during the cancelled A1 drain. Also recorded, not verified: on idle Cancel with an active materialization the Agent allows a startup call when a Ready user turn exists (`src/agent/loop_task.rs` ~2349-2354, ~3019-3025), so the reply that starts can sit at the held ordinal and show Interrupted until it settles.
- The inspector and the child viewports project at different widths. Each child's viewport keeps its own turn cache; the inspector shows one child at a time and clears its cache only on a theme change.
- Prompt arming has a dwell: a prompt must have been on screen before it accepts keys. Today arming happens in the draw (miso-tksp). Under local-state components it is ordinary state of the prompt component (`Arming`); the dwell stays 300 ms against `Clock`, not a frame count.
- Handlers must be idempotent where a user event can reach more than one mount.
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
- Tests that pinned the report mechanism became behaviour tests; the hold, screen/focus, child-prompt, key/draft and checklist tests stayed, and tests that read the turn use the derived summary.

## Trade-offs

- **Chosen: React-style components + pull-based stores + frame tick + named frame steps.** It follows tuirealm's grain and the owner's premise: immutable pointer-equal data and ratatui's buffer diff make draws cheap in CPU, so nothing needs to avoid or schedule them; the idle tty write is the accepted cost (US-7).
- **Reverses part of ADR-0013:** "the loop blocks between events, nothing polls" becomes a frame tick; `WatchPort` goes. ADR-0013's `Same`-gated change detection and typed access stand.
- **Replaces the earlier ADR-0014 draft:** its Elm state-in-Model rules and the draw report were never merged; ADR-0014 now records this design.
- **Rejected: a `use_effect` primitive** (named only as rejected). Most of what it would run is history-dependent and not derivable, and a generic primitive hides the order that the steps make explicit.
- **Rejected: deriving everything with `Memo`.** Queue order, launch order, delivery, the hold and arrival focus depend on earlier observations.
- **Rejected: a zustand-style store with per-selector subscriptions.** ADR-0013's reason stands; this store is pull-based with one root pointer per frame and no subscriptions.
- **Rejected: tuirealm attributes or `PropPayload::Any`.** Untyped, boxed on every push.
- **Rejected: caching rendered buffers.** Copying a buffer costs about as much as drawing it.
- **Known costs.** Idle CPU at the frame rate and an idle tty write and flush per frame (miso-n7i6.47); up to 16 ms input latency while frames fit in the interval. Ticks within a quarter interval of the last drawn frame are merged into it, so a slow frame costs one frame of latency, not one per Tick queued behind it. Component handlers are no longer pure; state changes in `on`, in the frame steps, and in a component's own draw. Layout depends on state lifted into the UiStore.
