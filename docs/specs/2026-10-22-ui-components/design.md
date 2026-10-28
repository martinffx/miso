# Typed, memoized UI components

Epic: miso-n7i6. Blocked on miso-m3hv (`docs/specs/2026-10-21-immutable-session-value/design.md`), which supplies `src/identity.rs` (`Same`, `same_vec_by`, `same_map`) and `impl Same for Session`. Follow-up: miso-xrq5 (extract the generic layer as a crate; also PromptFrame, PickerList and `tui-realm-stdlib`). Written against main after miso-m3hv (base b619376) and tuirealm 4.1.0. Decision record: [ADR-0013](../../adr/0013-lazy-typed-views-over-the-published-session.md).

## Problem

The UI learns about a Session change by polling, and then recomputes everything.

- The run loop wakes at least every 16 ms (`PollStrategy::Once(16ms)`, `model.rs:847-853`) to read the `SessionView`, even when nothing happened. Each Tick (250 ms) also sets `redraw`.
- When the Session changed, `sync_session` (`model.rs:1077-1177`) runs about a dozen derivation steps in order: turn summary, todo scans, `agents.sync` (a deep `Session ==`), prompt refresh, a root replan, and `apply_live_state`. A child-only or tool-progress publish pays for all of them.
- The replan clones every cached turn's lines (`projection/commit.rs:285`, `:310`, `:322`) even when no turn changed. A child view deep-clones its whole transcript to keep its last three lines (`agents.rs:520`), at least twice per frame.
- Data reaches components as string-keyed attrs (`Attribute::Custom`), and the permissions panel receives JSON on every sync (`model.rs:2143`). No component compares what it receives (`stream.rs`, `status.rs`, `permissions.rs`).
- Half the UI is not a component at all: todos, agent blocks, prompts, pickers and the inspector are drawn directly in `Model::view` (`model.rs:3204-3317`). `model.rs` is about 3,500 production lines.

Miso users get wasted work during streaming and subagent activity; developers get a Model that is the glue for everything.

## Scope

**In scope**
- A miso-free generic layer, `src/ui/component/`: `View`, `Component<V>`, `WatchPort<T,E>` and one generic widget, `ScrollList`. It imports only `crate::identity` (`Same`, from spec 1).
- Publishes arrive as a tuirealm user event (`AppEvent::SessionChanged`, handled as `UiMsg::SessionChanged`); the 16 ms poll goes.
- Session-derived displays become app views with typed props and a selector: stream section, activity, status bar, mode line, checklist, agent blocks, agent inspector, permissions panel.
- Session-driven side effects (scrollback commits, prompt arming, composer clear, restorations, failures) run once per change, guarded by `same`.
- Turn rendered lines are shared through `Arc`; child views stop cloning transcripts.
- One read-only Agent accessor, `SessionView::subscribe() -> watch::Receiver<Session>` (a clone of the receiver), so the port can await changes. `Same for Session` already exists from spec 1.

**Out of scope**
- Extracting the crate, `PromptFrame`, `PickerList` and adopting `tui-realm-stdlib` (all miso-xrq5). Prompt arming keeps `AppliedPrompt` equality as its dedupe and the prompt and picker panels stay drawn as today.
- Any visual change.
- Replacing `tui-realm-textarea` or the composer's editing model.
- Changing keyboard focus or input routing (still tuirealm).
- A zustand-style store, or moving UI-owned state out of the Elm Model.
- Any other Agent-side change (spec 1 owns sameness).

## User Stories

- **US-1 (must)** As a Miso user, I want a publish to do work only for the views whose data changed.
  - Given a child-only publish, then the stream section is not re-planned and the status bar, mode line and checklist are not updated.
  - Given a tool-progress publish, then only the stream section and activity update.
  - Given an idle tick, then only time-based views update (spinner, cursor blink, exit countdown) and no Session data is derived.
- **US-2 (must)** As a developer, I want every view to take typed props, so the compiler checks what it reads.
  - No `Attribute::Custom` key and no JSON cross from the Model to a view. This includes the composer's cursor style: the `TEXTAREA_CURSOR_STYLE` push goes.
  - Each view has one selector `fn(&Session, &Ui) -> Props`, the only code that knows which slice the view reads.
- **US-3 (must)** As a Miso user, I want long sessions to stay responsive.
  - Given unchanged turns, a replan copies none of their rendered lines.
  - A child view does not clone a transcript to show its last lines, and the inspector and viewport do not evict each other's caches.
- **US-4 (must)** As a Miso user, I want the UI to look and behave exactly as before.
  - The existing frame and scrollback assertions pass unchanged, except tests that read a counter or a private field.
  - The composer, prompts, pickers, permissions panel and inspector keep their key handling.
- **US-5 (must)** As a developer, I want a generic layer with no miso imports, so miso-xrq5 moves it into a crate without a rewrite.
- **US-6 (should)** As a developer, I want `model.rs` to shrink, because the sync glue and inline drawing move into views and selectors.
- **US-7 (must)** As a Miso user, I want an idle Miso not to wake 60 times a second.
  - Given no input and no publish, the loop wakes only for the 250 ms tick.
  - Given a publish, the UI handles `UiMsg::SessionChanged` without waiting for a poll.

## Constraints

- ADR-0008 (amended by ADR-0013): the UI is an Elm loop (`UiMsg` → `update` → `view`); the Agent is reached only through `Command` and the `SessionView`; nothing below the UI imports it. The generic layer imports neither the Agent nor the UI, only `crate::identity`.
- ADR-0009: the inline viewport and native scrollback behave as today.
- ADR-0003: parse at the boundary, test at the edges, about 800 production lines per file as a prompt to look for an unencoded state machine.
- tuirealm 4.1.0: async ports need the `async-ports` feature (tokio). `AppComponent::on` still routes input.
- Sameness follows ADR-0012: a false "changed" costs one extra update; a false "same" would hide a change, so `Same` never returns true for different values.
- Spec 1 must land first: `src/identity.rs` with `Same`, `same_vec_by`, `same_map`, and `impl Same for Session`, `LiveState`, `SessionKind`.

## Context

### Research

| Concern | Existing solution | Decision | Current requirement |
|---|---|---|---|
| Change gate | whole-Session `Same` (spec 1) at the UI gate in `sync_session` | modify (per-view selectors) | Child-only and live-only publishes must not rerun unrelated work |
| Session wake | polled every 16 ms (`model.rs:847-853`, `:3078-3088`) | delete; new `WatchPort<T,E>` | US-7 |
| tuirealm | 6 component types, 10 Ids (`ui/realm/types.rs:10-21`); `AppComponent::on` routes input | reuse for input; display-only mounts deleted | Keep input, focus, subscriptions |
| Typed props | `Attribute::Custom` + String/Flag/Pair payloads; permissions JSON (`model.rs:2143`); nothing compares attrs | new typed `Props` per view | US-2 |
| Display not in tuirealm | todos, agent blocks, prompts, pickers, inspector drawn in `view()` (`model.rs:3204-3317`) | modify (views for checklist, agent blocks, inspector); prompts and pickers unchanged | Same skip rule for every Session-derived display view |
| Selector bodies | `turn_from_session`, `status_bar_line`, `mode_line`, `waiting_sessions`, `TodoView`, `picker_items`, `render_session_until` | reuse | Each view reads one slice |
| Memo already present | `AppliedPrompt ==`, `SessionRenderCache`, `TurnRenderCache`, `ChildRenderCache`, `ScrollList` width cache, Stream live-text compare | fold into per-view private caches (`AppliedPrompt` stays) | One skip rule |
| Turn render cache | clones lines on hit (`commit.rs:285`), on store (`:310`), flattens (`:322`), `plan_line_commit` copies (`:593`, `:602`) | modify (`Arc<[RenderedLine]>`) | US-3 |
| Child views | deep `Session ==` (`agents.rs:186`); `viewport_lines` clones transcript (`:520`), ≥2×/frame; shared `turn_cache` at two widths | modify | US-1, US-3 |
| Every-tick work | `refresh_activity` every tick; `replan_latest_session` every frame | modify (memo) | Idle frames derive nothing |
| Widgets | hand-rolled `Paragraph` wrappers (`stream.rs`, `status.rs`) | keep ratatui `Paragraph` inside views; `tui-realm-stdlib` deferred to miso-xrq5 | No new UI dependency |
| Test seams | `UiHarness`, `FakeTerminal.inserted`, buffer text; counter `TurnRenderCache::projected` (the `snapshot_applications` counter is removed by spec 1) | reuse | Test behaviour at the edges |
| Size | `model.rs` ~3,520 production lines, `prompt.rs` 1,083, `composer.rs` 864 | modify | US-6 |

### Elm fit

Per-selector subscriptions that emit a `Msg` each (a zustand-style store) were considered and rejected. They mirror Session slices into Model fields, so two components can show different Session versions in one frame, and the Model stops being the single source of truth. The chosen shape keeps one source of truth: the Model holds the latest Session, and views read it through selectors in `view()`. Reference-equality skipping is Elm's `Html.lazy`.

### Gotchas

- Three clocks exist: the loop wake, the 250 ms Tick, and Session publishes. After this change a publish and a Tick are both events, and the loop blocks between them (`BlockCollectUpTo(8)` while a prompt is active so a key burst is still read, `BlockCollectUpTo(1)` otherwise). The Tick is the only idle wake. Time-based views (spinner, cursor blink, exit countdown) still depend on it.
- Selectors run every frame, including idle frames, so they must be O(1) (clone `Arc`s or imbl roots). Scans such as `turn_from_session`, todo completion counts and `waiting_sessions` move inside the view's `update`, which runs only when the props changed.
- Target (ADR-0014, Proposed; lands in T16-T22): components follow the Elm convention of [ADR-0014](../../adr/0014-elm-architecture-for-ui-components.md). A draw never changes `State`, it returns a report of what it showed, and nothing is written back from drawing. The first frame after a change may be drawn twice, and a dwell starts from the report.
- Some current effects are not display: `insert_history`, prompt arming (with its dwell timer), focus moves, composer clear on an accepted submission, restoration flush, failure notices. These need a run-once-per-change rule, not a lazy view.
- `ScrollList` never read a theme: it holds wrapped lines and scroll state and takes no style fields, so it moved into the generic layer unchanged. (`PromptPanel<K>` owning a Miso `Composer` blocks `PromptFrame`, which is why that is deferred.)
- The inspector and the child viewports project at different widths. Each child's viewport keeps its own turn cache in `AgentBlocksView`; the inspector shows one child at a time and keeps a single turn cache shared across siblings, which it clears only on a theme change.
- Ctrl-C's `Interrupted` is UI-owned state (`Model::interrupt` in `model.rs`); it enters the Activity view as an override prop, `ActivityProps.interrupted`. The Model holds it as a hold ordinal (`Option<usize>`): the position among assistant turns of the open assistant turn at Ctrl-C, or the assistant-turn count when none is open. It is held while the derived turn is active and the assistant turn at that ordinal is absent or still Streaming or AwaitingToolResponse; once that turn settles (or the derived turn goes idle) it is released, as it is by a new submit or a new Session id. After Ctrl-C the Agent keeps draining the cancelled stream and may publish deltas on the open turn; those do not clear the hold. A steering reply that starts after the cancelled turn settles is genuine work: it shows the spinner and its end probes git. Cancel promotes a queued steering turn at once, so the end state `[User Done, Assistant Interrupted, User Submitting]` must not stay held.
- Known residual race (recorded, not verified): Ctrl-C is handled while `latest_session` still shows A0 open but the Agent has already finished A0 and is streaming A1. Hold ordinal 0 then releases when the UI sees A0 Finalized, and the spinner shows during the cancelled A1 drain. No UI-only rule avoids both this and the original bug. Also recorded, not verified: on idle Cancel with an active materialization the Agent allows a startup call when a Ready user turn exists (`src/agent/loop_task.rs` ~2349-2354, ~3019-3025), so the reply that starts can sit at the held ordinal and show Interrupted until it settles; HEAD behaves the same.
- `AgentInspector` receives user events as well as `GlobalEvents`, so user-event handlers must be idempotent.

## Terminology

"Props", "View", "Component" and "selector" are used in the React/Elm sense. They are added to `src/ui/CONTEXT.md` (spec 2 T1 doc step), with `_Avoid_` notes: **View** is a typed, lazily updated renderer of one Session slice, not a **Session View** (the Agent's unrendered read access). New types use existing glossary names: `StreamSection` / `StreamSectionView` (not Transcript), `committed_line_cursor` (not `committed`), `ChecklistView` (not Todos). `Same` is defined by spec 1 (Session sameness).

## Architecture

### Layers

```
Miso app (src/ui/)
  Model (Elm)        update(UiMsg) + effects, sync_transcript, view() layout
  views/             app views: Props + selector + impl View (know Session, theme)
  realm/components/  input AppComponents: Composer, PromptKeys, GlobalEvents, permissions keys
Generic layer (src/ui/component/, becomes a crate in miso-xrq5; no miso types)
  View, Component<V>, WatchPort<T,E>, ScrollList        (imports only crate::identity)
Crate root
  src/identity.rs    Same, same_vec_by, same_map (spec 1)
External
  tuirealm (Application, listener, ports, focus, on() -> Msg)
  tui-realm-textarea (composer editor)
  ratatui (Frame, terminal)
```

### Generic layer

- `Same` comes from spec 1's `crate::identity` (impls for `Arc<T>` by `ptr_eq`, `Option`, tuples, scalars and strings by `==`, imbl `Vector` and `HashMap` via `same_vec_by` and `same_map`). Nothing moves; the generic layer imports it.
- `View`: `type Props: Clone + Same; fn update(&mut self, &Self::Props); fn render(&mut self, Rect, &mut Frame)`. Caches are private fields of the view, which is why `render` takes `&mut self`. There is no separate `Props` trait.
- `Component<V>`: keeps the last props. `set_props(P) -> bool` calls `View::update` only when `!props.same(last)` and returns whether it did; `draw(Rect, &mut Frame)` calls `render`; `view() -> &V` lets layout ask a concrete view for `desired_height`.
- `WatchPort<T,E>`: an async tuirealm port that awaits `watch::Receiver::changed()` and emits a fixed user event `E` per change; when the sender drops it emits a close event once. It needs tuirealm's `async-ports` feature. Registered with a 16 ms interval and `max_poll` 1, which caps frames at about 60/s. The user event is `AppEvent { SessionChanged, AgentClosed, Background }` (payload-free, `Eq`), handled as `UiMsg::SessionChanged`, `UiMsg::AgentClosed` and `UiMsg::BackgroundReady`. Background senders (git probe, file search) hold a `BackgroundSender`, which sends the `UiMsg` on the background channel and pokes a `watch::Sender<()>`; a second `WatchPort` turns that into `AppEvent::Background`, and `BackgroundReady` drains the channel.
- `ScrollList` (moved from `prompt.rs`) keeps its width cache private and takes no theme.

### Data flow

```
Agent:  LiveSession.update(..)            (publishes iff the Session changed; spec 1)
           |  watch
           v
WatchPort (async): SessionView changed  ->  AppEvent::SessionChanged
           |
update(UiMsg::SessionChanged):  latest = session.clone()
           effects: for each guarded slice, if !new.slice().same(old.slice()) { act }
           redraw = true
           |
(loop, after the update batch)  sync_transcript()   // idempotent, memoised
           |
view():  for each view:
           props = select(&latest, &ui)       // O(1)
           component.set_props(props)         // skips update when same (lazy)
           component.draw(area, frame)
(loop)   redraw flag is set by update (SessionChanged, Tick) and cleared by view()

Target (ADR-0014, Proposed; lands in T16-T22):
view():  ...
           report = component.draw(area, frame)   // never changes State
(loop)   dispatch UiMsg::Drawn(report) -> update applies it
         if the Model changed, draw once more (at most twice); no redraw flag
```

### Views and effects

Pure views run lazily in `view()`. Effects run once per change in `update`, because they act on the world (scrollback, focus, composer, command sends) and must not depend on how often `view()` runs. Effects replace the steps of `sync_session`:

| Effect | Guard slice | Today |
|---|---|---|
| Commit stable transcript lines to scrollback | `turns`, `delegation` | `apply_rendered_session`, `model.rs:1389` |
| Arm or retire a prompt, move focus (`AppliedPrompt` equality is the inner dedupe) | root and child awaiting/asked | `refresh_prompts`, `:1916` |
| Clear the composer, record history, open pickers on an accepted or failed submission | `live.submission` | `apply_live_state`, `:1101` |
| Flush restorations and acknowledge | `pending_restorations` | `:1101` |
| Show a failure notice | `live.error`, `prompt_failures`, `preparation_failures` | `:1101` |
| Reset UI state on a new session | `id` | `apply_session_snapshot`, `:1259` |

`derive_turn()` derives the turn from `turn_from_session`, then re-applies `failure_notice`. It runs only when `SessionDelta::turn_inputs_changed` (`src/ui/realm/model/session_delta.rs`) is true: `turns`, `live.error`, `live.submission`, the root's `prompt_failures` or the root's `preparation_epoch` changed. A child's progress is none of those, so it cannot release a held Interrupted. `derive_turn` keeps the hold (no `set_turn`) only while the derived turn is active and the held assistant turn is absent or still open; otherwise it clears the hold and sets the derived turn, so the end of work probes git through `ends_work_when_replaced_by`. The failure displays are separate effects, each behind its own guard, run in this order: `failure_notice` (inside `derive_turn`), preparation failures, `show_live_error`, prompt failures, submission failure. `show_live_error` runs when the turn inputs changed or preparation failures were just reported, so `live.error` wins over a preparation failure published in the same change. `ActivityProps.interrupted` (the hold is set) wins over a derived turn until released as described under Gotchas.

`sync_transcript()` is the one exception to "effects run in `update`". The loop runs it once per iteration, after the update batch and before `view()`. It plans the stream section and commits stable lines to scrollback, memoised on `turns`/`delegation`/`tool_progress` identity, width, theme, thinking tick and inspector-open. It runs outside `update` because its inputs include layout state that `update` does not own: the terminal width, the inspector-open flag and the animation tick can each change in the same batch as a publish, and a Resize or inspector toggle has no Session change at all. Running it per message would replan several times per batch; running it in `view()` would make a draw mutate scrollback. Once per iteration, memoised and idempotent, it replans at most once and `view()` never replans.

The composer cursor blink moves into the Composer. Today the Model counts ticks and pushes `TEXTAREA_CURSOR_STYLE` to the component as a custom attr, a Model-to-component custom attr that US-2 removes. Blink becomes Composer-local state, driven by its own Tick subscription (one blink per 2 Ticks, `accent_bold.reversed()` as today). The Model drops `cursor_tick`, `cursor_visible` and `refresh_cursor_style`.

### App views

| View | Session slice in props | UI state in props |
|---|---|---|
| StreamSectionView | `turns`, `delegation`, `tool_progress` (via the planned `Arc<RenderedSession>`) | width, theme, thinking tick, `committed_line_cursor` |
| Activity | `turns`, `live.error` | `interrupted` override, tick |
| Status bar | `settings.model` | pending model, git, theme |
| Mode line | `live.mode` | `exit_armed: bool`, theme |
| ChecklistView | `todos`, `turns` | scroll, expanded, theme (no width: the view memoises its height by the width asked of `desired_height`) |
| Agent blocks, inspector | `live.children` | hidden, `delivered`, selection, inspector scroll |
| Permissions panel | `kind.shell` rules | selected, adding |

The permissions panel's selection is clamped in the panel's `on_key` and when props are built; its scroll is a render cache inside `PermissionsView` that follows the selected row at the width drawn. Whether a child's result was delivered is one fact, `AgentViews.delivered` (an `imbl::HashSet` of child ids, passed to the agent blocks as a prop): a child first seen already settled, or whose `DelegatedResult` turn reached the root, is inserted. It replaces the per-child `ChildPhase`. The mode line is drawn from `footer::mode_line_armed(mode, exit_armed, theme)` and reads no clock.

The agent picker is refreshed by an effect guarded on `live.children`. Prompt panels and slash pickers are not views here (deferred); the permissions panel is a Model-owned struct whose keys a key-only component forwards.

UI-owned state stays in the Model and enters views only through props.

### Input

Composer (`tui-realm-textarea`), PromptKeys and GlobalEvents remain tuirealm `AppComponent`s. The permissions panel's key handling moves to a small key-forwarding component; its display becomes a view. Only the `GlobalEvents` mount subscribes to user events (plus `AgentInspector` for its own keys); user-event handlers must be idempotent.

### Seams

- Business logic is in the Model's `update` and the selectors. IO is in `WatchPort` and the terminal. The external seam into the UI is `UiMsg` (keys, ticks, `SessionChanged`) and `SessionView`.
- Views are tested through `Component` (props in, buffer out). Effects are tested through `UiHarness` (publish, then assert on scrollback, composer, focus and commands).

### Phasing inside one plan

1. P1: the kit (`View`, `Component`) and `WatchPort`, with `UiMsg::SessionChanged` replacing the poll; Composer-owned blink.
2. P2: `Arc`-shared turn lines; stream section view and `sync_transcript`.
3. P3: footer views: activity (with `derive_turn` and the interrupted override), status bar, mode line.
4. P4: checklist, agent blocks, inspector; `ScrollList` into the generic layer; permissions panel; remaining guarded effects.
5. P5: cleanup and boundary check, ADR-0013, `CONTEXT.md` terms, AGENTS.md pointers. ADR-0013 is written. One known deviation remains: `view()` records the prompt-arming state, while ADR-0008 allows only `update` to change state. Tracker issue miso-tksp covers it, is a follow-up outside this plan, and blocks closing T13 in the tracker.

Tasks that touch `model.rs` or `types.rs` are serialised through `depends_on` (T5 → T6 → T7 → T11; T10 after T2).

## API Design

One read-only accessor on the Agent seam: `SessionView::subscribe() -> watch::Receiver<Session>` (a clone of the receiver). New public items in the generic layer: `View`, `Component<V>`, `WatchPort<T,E>`, `ScrollList`; `Same` is spec 1's. In Miso's UI: `AppEvent` and `UiMsg::SessionChanged`/`AgentClosed` are added; the custom attr keys, the permissions JSON, `sync_session`, the 16 ms `PollStrategy`, the Model cursor-blink state and the display-only mounts (`Stream`, `Activity`, `Status`, `ModeLine`, `Permissions`) are removed together with their `Id` variants. New dependency feature: tuirealm `async-ports`. No `tui-realm-stdlib`.

## Data Model

None. Only the UI changes; the Session and `miso-session-v4` are untouched.

## Testing

- Generic layer: `Component` calls `update` once for equal props and again after a change; `WatchPort` emits once per change, not on an unchanged send, and the close event once. (`Same` impls are tested by spec 1.)
- Views: a table of props to buffer text for each app view, replacing attr-driven tests.
- Effects, through `UiHarness`: a child-only publish does not re-plan the root stream section or touch the status, mode line and checklist (observable through buffer and scrollback, not a counter); Interrupted survives an unrelated publish and a streamed delta after Ctrl-C (cancel drain) and is released when the cancelled turn settles, so a steering reply (coalesced, already Streaming, or seen through a stale view) shows the spinner; scrollback receives each stable line once; prompt dwell stays armed across unrelated publishes; an accepted submission clears the composer once.
- Existing frame and scrollback assertions stay as the regression suite; the two tests spec 1 T6 rewrote already cover the unchanged-publish and armed-prompt cases.
- `TurnRenderCache::projected` can stay as a test counter for the Arc-sharing check, or be replaced by pointer assertions on the shared lines.

## Trade-offs

- **Chosen: Elm subscription plus lazy views** ([ADR-0013](../../adr/0013-lazy-typed-views-over-the-published-session.md)). One source of truth, no torn frames, small interface.
- **Rejected: a zustand-style store with per-selector subscriptions.** It mirrors slices into Model fields, can show different Session versions in one frame, and duplicates `LiveSession` as a store.
- **Rejected: caching rendered buffers.** Copying a buffer costs about as much as drawing it; the work worth skipping is deriving what to draw, so caches live inside views.
- **Rejected: attrs through `PropPayload::Any`.** It stays inside the tuirealm API but boxes on every push, compares deeply by default, and fails at runtime on a wrong type.
- **Known costs.** Selectors run every frame and must stay O(1). Effects need harness tests, because a missed guard reruns an effect. `sync_transcript` is a second place (besides `update`) where Session-derived work runs, recorded in the ADR-0008 amendment. Migrating every component is a large change, so it is phased. The `async-ports` tokio feature adds a dependency. Prompt and picker panels keep their current drawing until miso-xrq5.
- **Limitations.** The Tick still redraws every 250 ms. Input still goes through tuirealm's thread-based crossterm listener. Identity checks that report "changed" falsely cost one extra update.

## Open Questions

None.
