# UI architecture guide

How the terminal UI is put together and how to add a component to it. This is a how-to; the decisions live in [ADR-0008](adr/0008-event-driven-layered-architecture.md) (layers), [ADR-0012](adr/0012-change-detection-by-structural-sharing.md) (`Same`), [ADR-0013](adr/0013-lazy-typed-views-over-the-published-session.md) (lazy typed views) and [ADR-0014](adr/0014-elm-architecture-for-ui-components.md) (the component convention). Terms such as Session, Stream Section, Checklist, Composer and Tick are defined once in [`src/ui/CONTEXT.md`](../src/ui/CONTEXT.md) and are used here as defined there.

Status note: ADR-0014 is Proposed. The views, `Component`, `WatchPort`, selectors and `SessionDelta` described below are built. The `Drawn` report, the per-component `State` + `Msg` shape and `Arc<UiTheme>` props are the convention the migration is moving to; where the code still differs (for example `Model::view` still clears a `redraw` flag and props still carry a cloned `UiTheme`), this guide describes the target and says so.

## 1. Layers and data flow

```
UI (Model::update)  ──Command──▶  Agent (owns the Session)
   ▲                                      │
   │                              LiveSession publishes
   │                                      ▼
   │                            watch::Receiver<Session>  (SessionView::subscribe)
   │                                      ▼
   │                      WatchPort ──▶ AppEvent::SessionChanged
   │                                      ▼
   │                      GlobalEvents ──▶ UiMsg::SessionChanged
   │                                      ▼
   └──────────── Model::update ──▶ sync_transcript ──▶ Model::view (draw)
                       ▲                                   │
                       └────── UiMsg::Drawn(report) ◀──────┘
```

Session flow (`src/agent/live_session.rs`, `src/ui/component/watch_port.rs`, `src/ui/realm/model.rs`):

1. The Agent's `LiveSession` publishes a new `Session` on a `tokio::sync::watch` channel. The UI holds only the read side, `SessionView`.
2. `WatchPort` awaits `changed()` and emits one fixed user event per change (`AppEvent::SessionChanged`, or `AppEvent::AgentClosed` when the sender drops). It carries no payload, so coalesced sends still show the latest Session. `Model::event_listener_config` registers it with a 16 ms interval and a `max_poll` of 1.
3. `GlobalEvents` (`src/ui/realm/components/global_events.rs`) maps the event to `UiMsg::SessionChanged`.
4. `Model::update` handles it in `on_session_changed`, which builds a `SessionDelta` (`src/ui/realm/model/session_delta.rs`) from the previous and new Session and runs each effect only for the slice that moved.
5. `Model::sync_transcript` runs once after the batch of updates and before the draw. It is the one writer besides `update` (ADR-0013).
6. `Model::view` draws. Each view takes props from a selector (for example `Model::checklist_props`). A draw returns a report of what it showed; the loop dispatches `UiMsg::Drawn(report)`, `update` applies it, and if that changed the Model the loop draws once more, at most twice per wake. (Target: today `view` still sets and clears `redraw`.)

Key flow: crossterm key event, then tuirealm routes it to the focused mount, then that mount's key forwarder (`GlobalEvents`, `PromptKeys` in `src/ui/realm/components/prompt.rs`, `PermissionsKeys` in `src/ui/realm/components/permissions.rs`, the `AgentInspector` mount) returns a `UiMsg`, then `Model::update` handles it and, when the Agent must act, calls `send_agent_command_or_error` with a `Command`, which reaches the Agent. The key-to-`Msg` mapping stays inside the component's module; there are no `UiMsg::<Component>(Msg)` wrappers. The Composer keeps its own input state and is exempt from the rules below.

Boundaries: `src/ui/component` imports only `crate::identity` (it is miso-free). `src/ui/views` holds typed views over the Session. `src/ui/realm` holds the Model, tuirealm mounts and effects. The UI never imports providers.

## 2. Anatomy of a component

A component is a convention, not a trait: `State` (owned, never mirrored), `Props` (selector output), `Msg`, `update(&mut State, &Props, Msg)`, and a draw that never changes `State`. The generic kit in `src/ui/component/view.rs` supplies `View` (`Props: Clone + Same`, `update`, `render`) and `Component<V>` (`set_props`, `draw`, `view`).

```rust
// Props: a selector's output. `Same` is the cheap "did it change" check (ADR-0012).
#[derive(Clone)]
pub(crate) struct FooProps { pub items: imbl::Vector<Item>, pub theme: Arc<UiTheme> }
impl Same for FooProps {
    fn same(&self, o: &Self) -> bool { same_vec(&self.items, &o.items) && self.theme.same(&o.theme) }
}

// State: owned by exactly one place (the view itself, or a Model field).
#[derive(Default)]
pub(crate) struct FooState { scroll: usize }
pub(crate) enum FooMsg { PageDown, Drawn(FooDrawn) }   // Drawn: target (ADR-0014)
pub(crate) struct FooDrawn { visible_rows: usize }     // what the draw really showed

pub(crate) struct FooView { state: FooState, /* memo that cannot change output */ rows: Option<Vec<Line<'static>>> }

impl View for FooView {
    type Props = FooProps;
    fn update(&mut self, props: &FooProps) { /* derive from props; drop memos */ }
    fn render(&mut self, area: Rect, frame: &mut Frame) { /* read State + Props; never write State */ }
}

// Target (ADR-0014; not in the kit yet): the Msg reducer and a draw that returns its report.
//   fn update(state: &mut FooState, props: &FooProps, msg: FooMsg)   // applies PageDown, Drawn
//   fn draw(&mut self, area: Rect, frame: &mut Frame) -> FooDrawn      // today `render` returns ()
```

The worked example is the Checklist, `src/ui/views/checklist.rs`:

- `ChecklistProps` carries the todos, the turns they settled in, and the UI state that shapes the rows (`expanded`, `scroll`, `theme`). Its `Same` compares with `same_vec`, `same_vec_by(.., Arc::ptr_eq)` and `==`.
- `ChecklistView` implements `View`. `update` derives the replacement count and drops the memos (`rows`, `height_memo`); `render` fills `rows` lazily, keyed by area size, and reuses them. The memo is filled in draw and dropped in `update`.
- The selector is `Model::checklist_props` in `src/ui/realm/model.rs`. It clones `imbl` vectors (O(1)) out of `latest_session`.
- `Model::sync_checklist` (an exception that runs inside `view()` and stays until T18) hands the props to `checklist_view: Component<ChecklistView>`; when the view reports that todos were replaced, the Model resets the scroll it owns and hands the props over again.

Where State lives: in the Model when more than one place reads or writes it (the Checklist's `todo_view: TodoView` is a Model field because key handling, paging and the view all need it), or inside the view when only it uses it. A piece of state that exists only sometimes is `Option<State>` (`None` is "absent"), not a flag plus a default value. Exactly one owner per piece of state; props carry a copy for the draw, never a second writable one.

## 3. React to this architecture

| React | Here |
| --- | --- |
| Component function | `draw(State, Props)`: `View::render` over its own state and props. |
| props | `Props` from an O(1) selector over `&Session` and Model UI state (`Model::checklist_props`). |
| `useState` | The component's `State`, owned by one view or one Model field. |
| `useReducer` | `update(&mut State, &Props, Msg)`; the closest match. |
| `useContext` | Theme, size and clock passed in `Props`. The theme is an `Arc<UiTheme>` so `Same` is a pointer check (target; today props hold a cloned `UiTheme` compared by `==`). No prop drilling, no shared mutable store. |
| `useMemo`, `React.memo`, `Html.lazy` | `Component::set_props` skips `update` when props are `Same`, plus a memo filled lazily in draw, keyed by its inputs and dropped in `update` (`ChecklistView::rows`). A memo may never change the output. |
| `useEffect` | An effect in `Model::update` guarded by a `SessionDelta` slice (`todos_changed`, `turns_changed`, `children_changed`, ...), never in draw. |
| `useLayoutEffect`, measure-then-render | The draw report and the `Drawn` message: draw, report what was shown, `update` applies it, draw again if the Model changed. |
| `useRef`, DOM measurement | The draw report (for example the width a prompt was shown at). Nothing is written back except through `Drawn`. |
| Controlled input | The Model owns the text and the view renders it. |
| Uncontrolled input plus ref | The Composer, which keeps its own input state (exempt). |
| `onClick` | Key forwarders mapping a key to a `UiMsg`. |
| Redux or zustand `useSelector` | Selectors over `&Session` and Model UI state. Rejected as a store: ADR-0013. |
| Data fetching | `Command` out to the Agent, Session publish in. |
| StrictMode double render | Draw is idempotent: drawing twice gives the same frame and the same state. |

Differences: there is no virtual-DOM diff (a view writes straight to a ratatui `Frame`, and `Same` only decides whether derived work reruns); no hook-order rules (state is plain fields); no mount or unmount lifecycle (a view lives as long as its Model field, and an absent piece of state is `None`).

## 4. Rules and anti-patterns

The five rules are in ADR-0014. In practice:

- **One owner per piece of UI state.** Anti-pattern: mirroring a Session slice into a Model field and also passing it as props. Example: the delivered-result fact is the single `AgentViews.delivered` set, replacing a per-child `ChildPhase`.
- **A draw never changes State.** Anti-pattern (miso-tksp): `view()` recording the prompt's arming/drawn state and `ScrollList`'s seen/scroll. The fix is a report that `update` applies.
- **Effects run in `update`, guarded by a slice.** Anti-pattern: an unguarded effect that reruns on every publish. Example: `if delta.turns_changed() || delta.children_changed()` around `record_delivered_results`. A missed guard needs a harness test.
- **Selectors stay O(1).** Clone `imbl` vectors and `Arc`s; never walk the transcript in a selector. The Checklist's `completed_todo_calls` walk runs in `update`, only when the props changed.
- **Memos must not change output.** `ChecklistView::rows` is filled lazily in draw, keyed by area size, and dropped in `update`; recomputing gives the same lines.
- **`Same` may say "changed" for equal values, never "same" for different ones.** Do not put an interior-mutable value behind an `Arc` that `Same` compares.
- **Handlers are idempotent.** `AgentInspector` also receives user events, so a user-event handler may run twice for one event.
- **No clock reads in a draw.** The mode line takes `exit_armed` as a prop instead of reading time.
- **`sync_transcript` is the one other writer** (ADR-0013); do not add a third.

## 5. Testing

Test at the edges (ADR-0003):

- **Views:** drive through `Component` with props in and buffer text out. The helper is `row_text` in `src/ui/realm/model/tests.rs`; the checklist's own tests are in `src/ui/views/checklist.rs`. Assert that equal props skip `update` through `Component::set_props` returning `false` (see `src/ui/component/view.rs`).
- **Effects:** drive through `UiHarness` in `src/ui/realm/model/tests.rs`: publish a Session (`Model::update_published`), then assert on scrollback, the Composer, focus and the commands sent. Never assert on private fields.
- **Ports:** `WatchPort` is tested with a real `watch` channel (emits once per send, nothing for `send_if_modified` that reports no change, the close event once).
- **Idempotence:** a draw twice in a row gives the same buffer; an unrelated publish leaves armed state (prompt dwell, Interrupted) untouched.
