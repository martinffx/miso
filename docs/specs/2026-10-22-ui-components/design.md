# Typed, memoized UI components

Epic: miso-n7i6. Blocked on miso-m3hv (`docs/specs/2026-10-21-immutable-session-value/design.md`), which supplies `Session::same_as` and the identity helpers. Follow-up: miso-xrq5 (extract the generic layer as a crate). Written against `feat/session-shared-state` (ADR-0011) at 204ad3a and tuirealm 4.1.0.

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
- A miso-free generic layer, `src/ui/component/`: `Same`, `Props`, `View`, `Component<V>`, `WatchPort<T>`, and generic widgets (`ScrollList`, `PickerList`, `PromptFrame`).
- Publishes arrive as a tuirealm event (`Msg::SessionChanged`); the 16 ms poll goes.
- Every Session-derived display becomes an app view with typed props and a selector: transcript, activity, status bar, mode line, todos, agent blocks, agent picker and inspector, prompt panel, permissions panel, pickers.
- Session-driven side effects (scrollback commits, prompt arming, composer clear, restorations, failures) run once per change, guarded by `same`.
- Turn rendered lines are shared through `Arc`; child views stop cloning transcripts.
- Adopt `tui-realm-stdlib` 4.1.0 for the widgets inside views.

**Out of scope**
- Extracting the crate (miso-xrq5).
- Any visual change.
- Replacing `tui-realm-textarea` or the composer's editing model.
- Changing keyboard focus or input routing (still tuirealm).
- A zustand-style store, or moving UI-owned state out of the Elm Model.
- Agent-side changes (spec 1).

## User Stories

- **US-1 (must)** As a Miso user, I want a publish to do work only for the views whose data changed.
  - Given a child-only publish, then the transcript is not re-planned and the status bar, mode line and todos are not updated.
  - Given a tool-progress publish, then only the transcript and activity update.
  - Given an idle tick, then only time-based views update (spinner, cursor blink, exit countdown) and no Session data is derived.
- **US-2 (must)** As a developer, I want every view to take typed props, so the compiler checks what it reads.
  - No `Attribute::Custom` key and no JSON cross from the Model to a view. stdlib attrs are set only inside `View::update`.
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
  - Given a publish, the UI handles `Msg::SessionChanged` without waiting for a poll.

## Constraints

- ADR-0008: the UI is an Elm loop (`UiMsg` → `update` → `view`); the Agent is reached only through `Command` and the `SessionView`; nothing below the UI imports it. The generic layer imports neither the Agent nor the UI.
- ADR-0009: the inline viewport and native scrollback behave as today.
- ADR-0003: parse at the boundary, test at the edges, about 800 production lines per file as a prompt to look for an unencoded state machine.
- tuirealm 4.1.0: async ports need the `async-ports` feature (tokio). `AppComponent::on` still routes input.
- `tui-realm-stdlib` 4.1.0 widgets are configured through attrs and draw through `Component::view(frame, area)`.
- Equality is by identity. A false "changed" costs one extra update; a false "same" would hide a change, so `Same` never returns true for different values.
- Spec 1 must land first: `Session::same_as`, `same_vec_by`, `same_map`.

## Context

### Research

| Concern | Existing solution | Decision | Current requirement |
|---|---|---|---|
| Change gate | whole-Session `same_as` (spec 1) at `model.rs:1084` | modify (per-view selectors) | Child-only and live-only publishes must not rerun unrelated work |
| Session wake | polled every 16 ms (`model.rs:847-853`, `:3078-3088`) | delete; new `WatchPort<T>` | US-7 |
| tuirealm | 6 component types, 10 Ids (`ui/realm/types.rs:10-21`); `AppComponent::on` routes input | reuse for input; display-only mounts deleted | Keep input, focus, subscriptions |
| Typed props | `Attribute::Custom` + String/Flag/Pair payloads; permissions JSON (`model.rs:2143`); nothing compares attrs | new typed `Props` per view | US-2 |
| Display not in tuirealm | todos, agent blocks, prompts, pickers, inspector drawn in `view()` (`model.rs:3204-3317`) | modify (views) | Same skip rule for every Session-derived display |
| Selector bodies | `turn_from_session`, `status_bar_line`, `mode_line`, `waiting_sessions`, `TodoView`, `picker_items`, `render_session_until` | reuse | Each view reads one slice |
| Memo already present | `AppliedPrompt ==`, `SessionRenderCache`, `TurnRenderCache`, `ChildRenderCache`, `ScrollList` width cache, Stream live-text compare | fold into per-view private caches | One skip rule |
| Turn render cache | clones lines on hit (`commit.rs:285`), on store (`:310`), flattens (`:322`), `plan_line_commit` copies (`:593`, `:602`) | modify (`Arc<[RenderedLine]>`) | US-3 |
| Child views | deep `Session ==` (`agents.rs:186`); `viewport_lines` clones transcript (`:520`), ≥2×/frame; shared `turn_cache` at two widths | modify | US-1, US-3 |
| Every-tick work | `refresh_activity` every tick; `replan_latest_session` every frame | modify (memo) | Idle frames derive nothing |
| Widgets | hand-rolled `Paragraph` wrappers (`stream.rs`, `status.rs`) | new dependency `tui-realm-stdlib` 4.1.0 | Adopted in this design |
| Test seams | `UiHarness`, `FakeTerminal.inserted`, buffer text; counters `snapshot_applications`, `TurnRenderCache::projected` | reuse; replace counters | Test behaviour at the edges |
| Size | `model.rs` ~3,520 production lines, `prompt.rs` 1,083, `composer.rs` 864 | modify | US-6 |

### Elm fit

Per-selector subscriptions that emit a `Msg` each (a zustand-style store) were considered and rejected. They mirror Session slices into Model fields, so two components can show different Session versions in one frame, and the Model stops being the single source of truth. The chosen shape keeps one source of truth: the Model holds the latest Session, and views read it through selectors in `view()`. Reference-equality skipping is Elm's `Html.lazy`.

### Gotchas

- Three clocks exist: the loop wake, the 250 ms Tick, and Session publishes. After this change a publish and a Tick are both events, and the loop blocks between them. Time-based views (spinner, cursor blink, exit countdown) still depend on the Tick.
- Selectors run every frame, including idle frames, so they must be O(1) (clone `Arc`s or imbl roots). Scans such as `turn_from_session`, todo completion counts and `waiting_sessions` move inside the view's `update`, which runs only when the props changed.
- Some current effects are not display: `insert_history`, prompt arming (with its dwell timer), focus moves, composer clear on an accepted submission, restoration flush, failure notices. These need a run-once-per-change rule, not a lazy view.
- `PromptPanel<K>` owns a Miso `Composer` as its note editor, and `ScrollList` and the picker renderers read Miso themes. Both must shed those before they can be generic.
- The inspector and the child viewport share one `turn_cache` per child at different widths, so `reset_for` wipes it on every switch.
- Ctrl-C's `Interrupted` is UI-owned state (`model.rs:3015`); after this change it enters the Activity view as an override prop.

## Terminology

"Props", "View", "Component" and "selector" are used in the React/Elm sense inside the generic layer and are defined in the module docs, not in a CONTEXT.md. The UI glossary (`src/ui/CONTEXT.md`) keeps its terms; "Session View" there refers to the Agent's published value and is unchanged. No `CONTEXT.md` change is needed unless implementation introduces a user-visible term.

## Architecture

### Layers

```
Miso app (src/ui/)
  Model (Elm)        update(Msg) + effects, view() layout
  views/             app views: Props + selector + impl View (know Session, theme)
  realm/components/  input AppComponents: Composer, PromptKeys, GlobalEvents, permissions keys
Generic layer (src/ui/component/, becomes a crate in miso-xrq5; no miso types)
  Same, Props, View, Component<V>, WatchPort<T>, ScrollList, PickerList, PromptFrame
External
  tuirealm (Application, listener, ports, focus, on() -> Msg)
  tui-realm-stdlib (widgets, private to views)
  tui-realm-textarea (composer editor)
  ratatui (Frame, terminal)
```

### Generic layer

- `Same`: `fn same(&self, other: &Self) -> bool`. Implemented for `Arc<T>` (`ptr_eq`), `Option`, tuples, small scalars and strings (`==`), and imbl `Vector` and `HashMap` through spec 1's `same_vec_by` and `same_map`. Those two helpers move into this layer.
- `Props: Clone + Same`.
- `View`: `type Props: Props; fn update(&mut self, &Props); fn render(&mut self, Rect, &mut Frame)`. Caches are private fields of the view, which is why `render` takes `&mut self`.
- `Component<V>`: keeps the last props. `set_props(P) -> bool` calls `View::update` only when `!props.same(last)` and returns whether it did; `draw(Rect, &mut Frame)` calls `render`.
- `WatchPort<T>`: an async tuirealm port that awaits `watch::Receiver::changed()` and emits one user event per change. It needs tuirealm's `async-ports` feature.
- Generic widgets take plain style fields in their props instead of a theme:
  - `ScrollList` (today `prompt.rs:103`), with its width cache private.
  - `PickerList` (today `slash/render.rs`).
  - `PromptFrame` (today `PromptPanel<K>`, `prompt.rs:353`), which reserves an area for the note editor; the app draws its composer there.

### Data flow

```
Agent:  LiveSession.update(..)            (publishes iff the Session changed; spec 1)
           |  watch
           v
WatchPort (async): SessionView changed  ->  Msg::SessionChanged
           |
update(Msg::SessionChanged):  latest = session.clone()
           effects: for each guarded slice, if !new.slice().same(old.slice()) { act }
           redraw = true
           |
view():  for each view:
           props = select(&latest, &ui)       // O(1)
           component.set_props(props)         // skips update when same (lazy)
           component.draw(area, frame)
```

### Views and effects

Pure views run lazily in `view()`. Effects run once per change in `update`, because they act on the world (scrollback, focus, composer, command sends) and must not depend on how often `view()` runs. Effects replace the steps of `sync_session`:

| Effect | Guard slice | Today |
|---|---|---|
| Commit stable transcript lines to scrollback | `turns`, `delegation` | `apply_rendered_session`, `model.rs:1389` |
| Arm or retire a prompt, move focus | root and child awaiting/asked | `refresh_prompts`, `:1916` |
| Clear the composer, record history, open pickers on an accepted or failed submission | `live.submission` | `apply_live_state`, `:1101` |
| Flush restorations and acknowledge | `pending_restorations` | `:1101` |
| Show a failure notice | `live.error`, `prompt_failures`, `preparation_failures` | `:1101` |
| Reset UI state on a new session | `id` | `apply_session_snapshot`, `:1259` |

### App views

| View | Session slice in props | UI state in props |
|---|---|---|
| Transcript | `turns`, `delegation`, `tool_progress` | width, theme, thinking tick, committed line count |
| Activity | `turns`, `live.error` | turn-summary override (Interrupted), tick |
| Status bar | `settings.model` | pending model, git, theme |
| Mode line | `live.mode` | exit countdown, theme |
| Todos | `todos`, `turns` | scroll, expanded |
| Agent blocks, picker, inspector | `live.children` | hidden, selection, inspector scroll |
| Prompt panel | root and child awaiting/asked | prompt queue, focus, note editor |
| Permissions panel | `kind.shell` rules | selected, adding, scroll |
| Pickers | none | picker state |

UI-owned state stays in the Model and enters views only through props.

### Input

Composer (`tui-realm-textarea`), PromptKeys and GlobalEvents remain tuirealm `AppComponent`s. The permissions panel's key handling moves to a small input component; its display becomes a view.

### Seams

- Business logic is in the Model's `update` and the selectors. IO is in `WatchPort` and the terminal. The external seam into the UI is `Msg` (keys, ticks, `SessionChanged`) and `SessionView`.
- Views are tested through `Component` (props in, buffer out). Effects are tested through `UiHarness` (publish, then assert on scrollback, composer, focus and commands).

### Phasing inside one plan

1. The kit (`Same`, `Props`, `View`, `Component`) and `WatchPort`, with `Msg::SessionChanged` replacing the poll.
2. Transcript, with `Arc`-shared turn lines and the replan guarded by its slice.
3. Footer views: activity, status bar, mode line.
4. Todos, agent blocks, picker, inspector; prompt panel.
5. Permissions panel and pickers.

## API Design

No external API change. New public items in the generic layer: `Same`, `Props`, `View`, `Component<V>`, `WatchPort<T>`, `ScrollList`, `PickerList`, `PromptFrame`. In Miso's UI: `Msg::SessionChanged` is added; the custom attr keys, the permissions JSON, `sync_session`, the 16 ms `PollStrategy` and the display-only mounts (`Stream`, `Activity`, `Status`, `ModeLine`, `Permissions`) are removed. `SessionView` exposes its `watch::Receiver` so the port can await it. New dependencies: `tui-realm-stdlib = "4"` and tuirealm's `async-ports` feature.

## Data Model

None. Only the UI changes; the Session and `miso-session-v4` are untouched.

## Testing

- Generic layer: `Component` calls `update` once for equal props and again after a change; `Same` impls never report same for different values; `WatchPort` emits once per change and not on an unchanged send.
- Views: a table of props to buffer text for each app view, replacing attr-driven tests.
- Effects, through `UiHarness`: a child-only publish does not re-plan the root transcript or touch the status, mode line and todos (observable through buffer and scrollback, not a counter); Interrupted survives an unrelated publish; scrollback receives each stable line once; prompt dwell stays armed across unrelated publishes; an accepted submission clears the composer once.
- Existing frame and scrollback assertions stay as the regression suite; `snapshot_applications` is replaced.
- `TurnRenderCache::projected` can stay as a test counter for the Arc-sharing check, or be replaced by pointer assertions on the shared lines.

## Trade-offs

- **Chosen: Elm subscription plus lazy views.** One source of truth, no torn frames, small interface.
- **Rejected: a zustand-style store with per-selector subscriptions.** It mirrors slices into Model fields, can show different Session versions in one frame, and duplicates `LiveSession` as a store.
- **Rejected: caching rendered buffers.** Copying a buffer costs about as much as drawing it; the work worth skipping is deriving what to draw, so caches live inside views.
- **Rejected: attrs through `PropPayload::Any`.** It stays inside the tuirealm API but boxes on every push, compares deeply by default, and fails at runtime on a wrong type.
- **Known costs.** Selectors run every frame and must stay O(1). Effects need harness tests, because a missed guard reruns an effect. Migrating every component is a large change, so it is phased. `tui-realm-stdlib` and the `async-ports` tokio feature add dependencies.
- **Limitations.** The Tick still redraws every 250 ms. Input still goes through tuirealm's thread-based crossterm listener. Identity checks that report "changed" falsely cost one extra update.

## Open Questions

None.
