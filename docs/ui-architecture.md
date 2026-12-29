# UI architecture guide

How the terminal UI is put together and how to add a View to it. This is a how-to; the decisions live in [ADR-0008](adr/0008-event-driven-layered-architecture.md) (layers), [ADR-0012](adr/0012-change-detection-by-structural-sharing.md) (`Same`), [ADR-0013](adr/0013-lazy-typed-views-over-the-published-session.md) (typed views over the published Session) and [ADR-0014](adr/0014-react-style-components-stores-and-a-frame-tick.md) (React-style components, stores and a frame tick). Terms such as Component, View, Props, Store, Selector, Screen, Frame, Frame Step, Stream Section, Checklist and Composer are defined once in [`crates/ui/CONTEXT.md`](../src/ui/CONTEXT.md) and are used here as defined there. The design behind the current shape is in [`specs/2026-10-22-ui-components/design.md`](specs/2026-10-22-ui-components/design.md).

## 1. Layers and data flow

```
Views (tuirealm)       ──Command──▶  Agent Store ──▶ Agent (owns the Session)
   ▲  │ select                           ▲                  │ LiveSession publishes
   │  ▼                                  │ pin_root         ▼
   │ Selectors ◀── UI Store         once per frame   Remote (folds the Daemon's Feed)
   │                                     │
   └──── frame Tick ──▶ Runtime::begin_frame ──▶ prepare_frame ──▶ view (draw)
```

Session flow (`crates/agent/session/src/live_session.rs`, `crates/ui/store/src/agent.rs`, `crates/ui/app/src/realm/run.rs`):

1. The Agent's `LiveSession` changes the `Session` and the Daemon sends what changed over the Feed. The `AgentStore`'s `Remote` folds those updates into its own copy of the Session (a Replica). Nothing wakes the UI for an update.
2. The frame clock (`crates/ui/app/src/realm/frame_clock.rs`), the one port that also reads terminal input, sends a frame `Tick` every 8.33 ms, or every 40 ms after 50 ms without input or a changed screen (a Find still searching counts as one); two changed frames within 100 ms end that rest, so slow frames do and a blinking cursor does not. A due `Tick` goes before waiting input. A `Tick` that draws (see step 5) runs `Runtime::begin_frame`, which reads the terminal size, drains the copies the clipboard finished into the UI Store (writing to the terminal what they still owe it), folds in what the Daemon sent (`AgentStore::drain_inbound`, then the git answer through `take_daemon_git`), then `observe_agent`: it reads the closed state, then runs `observe_session` (which drains the settled replies first, then calls `AgentStore::pin_root`), then `on_agent_closed` if the Agent was closed when read, then `probe_when_work_ends` and `focus_keys`. The Remote changes only in `drain_inbound`, which runs before the closed state is read, so one frame sees a consistent Session and link; an outcome folded before the connection was lost still settles its submission.
3. `observe_session` ignores a root that is `Same` as the last one, except that a settled outcome reply to a root request still releases the interrupt hold. Otherwise it runs named steps, each running only when its slice moved between the last observed root and the new one (a predicate in `crates/ui/app/src/realm/steps.rs`): new-session reset, checklist, agents (children, then delivered results and the prompt queue), then settle the submission (driven by its reply), restorations, refused prompts (driven by their replies), error and `pending_model`, and hold release. A publish that moves one slice repeats none of the others. A refused Cancel reply releases the hold.
4. In Scrollback Mode `Runtime::prepare_frame` runs `commit_stream_section`, which plans the Stream Section and commits newly stable lines to scrollback. While a child is viewed the root's output is left alone. Fullscreen Mode, the default, has no Native Scrollback, so it skips this, the banner insert and the scrollback flush at exit. Its own exit flush (`flush_on_exit`) prints the root Transcript to stdout once the terminal is restored.
5. `Runtime::view` draws through the App view (`crates/ui/app/src/realm/app.rs`): it measures each visible View, lays them out (`crates/ui/app/src/realm/layout.rs`) and calls each one's `view`. Only the frame `Tick` draws (`frame_or_wake`); a `Tick` within a sixteenth of the interval (0.5 ms) of the end of the last drawn frame is merged into it, so Ticks stacked behind a slow frame do not draw. The loop takes one event per `app.tick(Once(250 ms))`, whose bounded wait lets it see a quit signal when no event comes, handles it fully, and re-derives focus, so a later key never routes to stale focus. A keypress or a publish shows up to one frame later: 8.33 ms, or up to 40 ms for a publish that arrives during a rest.

Time: one animation phase (`Runtime::read_phase`, 250 ms periods against the `Clock`) drives the spinner (the root and a child's view draw it) and the thinking title. The Composer's cursor blinks every 500 ms against the `Clock`. The elapsed time in the Activity Row and the Agent List reads the injected `WallClock`: `begin_frame` stores it in `UiState.now` once per frame. A draw reads the clocks only through these, never directly.

Key flow: crossterm key event, then tuirealm routes it to the View the Screen says has the keys (`focus_keys` derives it), then that View's `on` changes its own state or dispatches to a store; it returns no message for state it can reach (`UiMsg` is only `Tick`, which the Runtime handles). After every polled event, even one that returns no message, the Runtime re-derives the Screen and sets focus. When the Agent must act, the View calls a named Agent Store action (`submit`, `cancel`, `decide`, `reply`, `set_mode`, `set_model`, `ack_restoration`, `add_shell_rule`, `remove_shell_rule`, `remove_mcp_rule`, `reconnect_mcp_server`, `set_setting`); `AgentStore::dispatch` is private. An action returns whether it reached the Agent and records the error if the Agent is gone. The permission, question and Config prompts select their head from the Agent Store and call `decide` or `reply` themselves. `GlobalEvents` (`crates/ui/views/src/global_events.rs`) is a thin View for keys and Tick and holds no state; the terminal's size is read once per frame (`read_terminal_size`), not from resize events. The App view asks each mounted View for its rows through `Measure`, reached by typed access, so the Runtime holds no prompt handles; the Stream Section belongs to the Runtime (`StreamPlanner`, `crates/ui/app/src/realm/stream_section.rs`) and the Stream View draws it. Nothing is copied into the UI Store each frame: the frame's phase, the Git Snapshot, the active theme, the Exit Confirmation, the inspected child, the Transcript's Position and what it is doing besides (a selection, select mode or find), the last copy to end, whether the Config Prompt and the permissions panel are open, and quit are UI Store facts written by the event that changes them. The awaiting submission, the Model ID picked, the prompt queue and the child agents (with their launch order and delivered results) are Agent Store facts, and the Screen is derived from both (`shown_prompt`, `crates/ui/store/src/screen.rs`). The Agent Rows are the View `AgentRows` (`crates/ui/views/src/agent_rows.rs`, Props and rows in `crates/ui/components/src/agent_rows.rs`) over the pure `agent_rows` in `crates/ui/views/src/agents.rs`. A Viewed Subagent, and in Fullscreen Mode main too, is drawn by the View `Transcript` (`crates/ui/views/src/transcript.rs`, layout in `crates/ui/components/src/transcript/`), which keeps one layout per turn and reads its Position from the UI Store's transcript slice (`crates/ui/store/src/ui/transcript.rs`), main's and the child's apart. In Fullscreen Mode the Runtime hands it the startup banner as main's first entry, it draws the follow control in its bottom row, and the root layout (`Layout::fill`) gives it every spare row in place of the Stream Section. Its draw only clamps what it shows; the frame `Tick` turns a held Position whose last draw reached the end into following the latest output, unless Enter in find left the view there. A Mouse Selection (`views/transcript/mouse_selection.rs`) is the Transcript's own state, over the Session pinned at the press; the UI Store holds only whether there is one, which the Composer clears on a key or a paste. Select mode (`views/transcript/select_mode.rs`) shares that state and its copy; while it is on, the Screen gives the Transcript the keys, but the focus stays on the Composer, which ignores all but a cancel key: the Transcript takes them from its subscription to every event. Find (`views/transcript/find.rs`) has the keys the same way, except that the Composer also toggles Verbosity and hides its cursor, and excludes a selection: its query is a `TextEditor`, and it searches the live Session (`components/transcript/search.rs`), a bounded step on each `Tick` over the layout last drawn, not in the draw, which only lights what was found. The MCP status rows are the View `McpStatusRows` (`crates/ui/views/src/mcp_status.rs`, rows in `crates/ui/components/src/mcp_status.rs`): it selects the root's MCP state from the Agent Store, and keeps its rows in a `Memo` keyed on it. Apart from the Stream Section, the Runtime holds no UI state; the root layout is a pure function in `crates/ui/app/src/realm/layout.rs`. The pickers are the Picker View (`crates/ui/views/src/picker.rs`): a Modal has the keys from the Screen and acts on the stores itself.

Boundaries: `crates/ui/components` holds the Components: typed Props, row-building over the Session, themes, and `Memo` and `ScrollList`, which are miso-free and import only `miso_core::identity`. `crates/ui/views/src` holds the Views and their selectors, `crates/ui/store` the stores, and `crates/ui/app` the application: the Runtime, the steps and the terminal. Its one entry point is `miso_ui::run`. Components and stores do not know each other, and no UI crate depends on the agent or a provider, so the compiler rejects such an import ([ADR-0025](adr/0025-workspace-crates.md)).

## 2. Anatomy of a View

A View is a tuirealm `AppComponent` that owns its local state (selection, an arming timer), selects what it shows from the stores in `view`, keeps expensive derived values in a `Memo` and draws with Components. The Checklist (`crates/ui/views/src/todos.rs`) is the worked example:

- `checklist_props(agent, ui, theme)` is the Selector: it clones the `imbl` todo vector (O(1)) from the Agent Store's root and reads `checklist_expanded` from the UI Store. `ChecklistProps` (`crates/ui/components/src/checklist.rs`) implements `Same` with `same_vec`, `==` and the theme.
- `ChecklistView`, the Component beside it, keeps the wrapped rows in a `Memo<RowsKey, _>`; the rows are rebuilt only when the todos, the expansion, the theme or the width change.
- `Checklist` owns the `ChecklistView`. Its `view` selects, fills the memo and renders, cutting the rows to the height it is given. It does not scroll and writes nothing else.
- Whether the Checklist is expanded is in the UI Store (`UiState::checklist_expanded`) because the root layout needs it to size the Checklist. The wrapped rows stay local.

```rust
// Selector: pure, O(1), owned by no View.
pub(crate) fn checklist_props(agent: &Shared<AgentStore>, ui: &Shared<UiStore>, theme: &UiTheme) -> ChecklistProps { /* ... */ }

// Props: `Same` is the cheap "did it change" check (ADR-0012), used as the Memo's dependency.
impl Same for ChecklistProps { fn same(&self, o: &Self) -> bool { /* same_vec(..) && .. */ } }

// View: tuirealm `Component::view(&mut self, frame, area)` selects, memoises, draws.
```

Where state lives: in the View when only it uses it; in the UI Store (`crates/ui/store/src/ui.rs`) when the root layout or several Views need it (terminal size, `checklist_expanded`, the frame's phase, the Git Snapshot, the Exit Confirmation, the inspected child, the Transcript's Position, the turn state); in the Agent Store the pinned root, the Agent-gone error and what the UI knows of the Agent that the Session does not state (the awaiting submission, the pending Model ID, the prompt queue, the child agents). A piece of state that exists only sometimes is an `Option` or an enum, not a flag plus a default. One owner per piece of state.

The Screen (`crates/ui/store/src/screen.rs`) is `Screen { base, prompt, keys, agent_list, modal_picker }`, derived from the root and the UI Store and never stored. `base` is the root layout, a child's view (`Base::Subagent`) or the permissions panel (the panel outranks the child's view); `prompt` is at most one prompt (a question, an approval or the Config Prompt), derived by `shown_prompt` from the Agent Store's head prompt and whether the Config Prompt is open, so a question over the open permissions panel is one Screen; `keys` names who receives keys (the Composer, the Agent List, the permissions panel, a Modal picker or a prompt); `agent_list` is `Hidden`, `Shown` or `Focused` (shown and asking for the keys); `modal_picker` says a Modal is open and hides the Composer. A prompt on screen has the keys over any base and replaces the Composer: it is not drawn, but stays mounted and keeps its draft, and a prompt that arrives closes any open picker. List Focus gives the Agent List the keys: Down from an empty prompt draft gives it the keys, Up and Down move its cursor (`UiState.list_cursor`, apart from `inspected`), Enter views the highlighted agent, and Enter, Up from main, typing or Esc return the keys to the Composer. There is no Ctrl-O.

## 3. React to this architecture

| React | Here |
| --- | --- |
| Component function | A View's `Component::view(&mut self, frame, area)`. |
| props | A Selector's output (`checklist_props`), `Same`-comparable. |
| `useState` | The View's own fields; or a UI Store fact when the layout needs it. |
| `useReducer`, Redux | The UI Store's `reduce(state, action)`, a concrete pure reducer (`UiAction`). No generic `Store<S, A>`. |
| `useContext`, `useSelector` | A `Shared<AgentStore>` or `Shared<UiStore>` handle held by the View, read through Selectors in `view`. |
| `useMemo`, `React.memo` | `Memo<D: Same, T>` (`crates/ui/components/src/memo.rs`): recomputes only when deps are not `Same`. |
| `useEffect` | None. Work that reacts to the Session is a named step in `steps::apply` with a predicate over the previous and the new root in `steps.rs`. |
| `useRef`, measure-then-render | Local state clamped in the draw (`ScrollList`'s scroll); a View's `desired_height` that the layout asks for. |
| Controlled input | A store owns the value; the View renders it and dispatches each edit. Never the Runtime. |
| Uncontrolled input | A prompt note, which keeps its own input state in a `TextEditor`. The Composer is controlled: it renders the Composer Store's draft and dispatches each edit. |
| `onClick` | A View's `on(event)`: changes its own state or dispatches to a store. |
| Data fetching | A named Agent Store action (`submit`, `decide`, ...) out, the pinned root in. |
| Reconciliation | None. `Memo` and `Same` skip derived work; ratatui diffs the buffer. |

Differences: no virtual DOM; no hook-order rules; no mount lifecycle (a View lives as long as its mount); the stores are pull-based, with no subscriptions, and a frame sees one pinned root.

## 4. Rules and anti-patterns

- **One owner per piece of UI state.** Anti-pattern: mirroring a Session slice into a Runtime field and also selecting it in the View. Example: the delivered-result fact is the Agent Store's children slice, which the Agent Rows select instead of a copy.
- **A draw writes nothing but its own clamped state.** Anti-pattern: a draw that dispatches to a store or arms another View.
- **Session-reacting work is a named step with a moved predicate.** Anti-pattern: an unguarded step that reruns every frame. A new step gets a predicate in `steps.rs` and a harness test.
- **Reset keys compare with `PartialEq`, never `Same`.** The session id and the todo list reset scroll, selection, expansion or the dwell, so a false "changed" is visible.
- **Selectors stay O(1).** Clone `imbl` vectors and `Arc`s; a scan goes inside a `Memo` keyed on the slice, as `SessionTurnMemo` does for the turn.
- **Derive, do not store, what a Session says.** The turn summary is `shown_turn` (`crates/ui/store/src/turn.rs`); the Screen is `screen`. Store only history the Session no longer states (the prompt queue order, the hold, the override).
- **`Same` may say "changed" for equal values, never "same" for different ones.** Do not put an interior-mutable value behind an `Arc` that `Same` compares.
- **Handlers are idempotent** where a user event can reach more than one mount.
- **No clock reads except through the injected `Clock` and `WallClock`.** Time-based state (the dwell, the blink, the phase) is a function of the `Clock`; the Activity Row's elapsed time is a function of `UiState.now`, which `begin_frame` reads from the `WallClock`. A draw never reads either.
- **A `Tick` is not a unit of time.** Anything that moves by itself goes by the `Clock`: edge scrolling moves at most one row every 12 ms, which is every second `Tick`, about 60 rows a second.
- **Do not hold a `Shared` borrow across a call that borrows the same handle.**

Known costs, from ADR-0014: idle CPU, since a resting clock still runs about 25 frames a second, each running its steps and drawing into the buffer, though an unchanged frame writes nothing to the terminal; handlers are not pure; layout depends on state lifted into the UI Store; up to 8.33 ms input latency while frames fit in the interval; when they do not, the Ticks that queued behind a frame (within a sixteenth of the interval of its end) are merged into it, so keys wait behind at most one frame rather than one per queued Tick.

## 5. Testing

Test at the edges (ADR-0003):

- **Views and Components:** inline tests in `crates/ui/views/src/*.rs` and `crates/ui/components/src/*.rs`. A View test builds the View with injected stores (`test_support::detached`, `Shared<UiStore>`) and a frozen clock, draws it into a ratatui test buffer and asserts on text; keys in, store state and commands out.
- **Memo and stores:** `Memo` recomputes on changed deps and not on `Same` deps (`crates/ui/components/src/memo.rs`); `AgentStore` tests cover `pin_root`, `select` and its actions reaching, or failing to reach, the Daemon connection, observed through `FakeConnection` and `ActionReceiver` (`crates/ui/store/src/agent.rs`).
- **Frame steps and flows:** `UiHarness` in `crates/ui/app/src/realm/run/tests/harness.rs` drives a `Runtime<FakeTerminal>`, with `FakeTerminal` and `frozen_clock`. Publish a Session with `Runtime::update_published` (it reaches the store as protocol updates over a `FakeConnection`), run a frame, and assert on scrollback, the Composer, focus and commands sent. Never assert on private fields. Runtime tests cover cross-component wiring; test a step, a View or a store at its own level.
- **Idempotence:** a frame with no publish changes nothing; an unrelated publish leaves armed state (prompt dwell, Interrupted) untouched.
