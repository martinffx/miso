# UI Views and Components

Convention (ADR-0014): a View is a tuirealm `AppComponent` that owns its local state, selects what it shows from the stores in `view`, keeps expensive derived values in a `Memo`, draws with Components, and handles its own events in `on`. A Component draws its Props, reads no Store and sends no Command. Shared state lives in the Agent Store and the UI Store. Full how-to: `docs/ui-architecture.md`.

## Where pieces live

| Piece | Path |
| --- | --- |
| `Memo`, `ScrollList` (miso-free kit) | `crates/ui/components/src/memo.rs`, `crates/ui/components/src/scroll_list.rs` |
| `AgentStore` (pinned root, named actions that send each `Command`, Agent-gone error; slices: `prompts.rs`, `children.rs`, `submission.rs`) | `crates/ui/store/src/agent.rs`, `crates/ui/store/src/agent/` |
| `UiStore` (reducer: `UiState`, `UiAction`, selectors) | `crates/ui/store/src/ui.rs` (picker slice: `ui/picker.rs`; transcript slice: `ui/transcript.rs`) |
| `Shared<S>` handle | `crates/ui/store/src/lib.rs` |
| `Screen { base, prompt, keys, agent_list, modal_picker }` | `crates/ui/store/src/screen.rs` |
| Derived turn summary (`shown_turn`, `TurnState`) | `crates/ui/store/src/turn.rs`; the turn types (`TurnSummary`, `SessionTurns`, `CurrentRun`) are in `crates/core/src/turn.rs` |
| Frame steps (free functions gated on their slice; `steps::apply`) | `crates/ui/app/src/realm/steps.rs`, `steps/` |
| Props and row-building over the Session, and the pure helpers they use (`projection/`, `text.rs`, `footer.rs`, `agent_header.rs`, `thinking_indicator.rs`, `mcp_status.rs`) | `crates/ui/components/src/` (`checklist.rs` has the `Memo` example); the crate depends only on `miso-core`, so the Runtime fills `banner::BannerProps` |
| Views and their selectors (`checklist_props`, `activity_props`, `status_bar_props`, `mode_line_props`, `agent_rows`) | `crates/ui/views/src/` (`todos.rs`, `activity.rs`, `status_bar.rs`, `mode_line.rs`, `stream_section.rs`, `agent_rows.rs`, `mcp_status.rs`, `transcript.rs`, `config_prompt.rs`, `permissions.rs`, `permission_prompt.rs`, `question_prompt.rs`, `global_events.rs`, `composer.rs`, `picker.rs`); `viewed_agent.rs` holds what the Composer does with the Viewed Agent |
| Runtime: terminal, Application, store handles, clock, the frame loop (`begin_frame`, `observe_agent`, `observe_session`, `prepare_frame`, `sync_focus`, `view`); startup metadata; mounting | `crates/ui/app/src/realm/run.rs`, `run/build.rs`, `run/startup.rs`; the frame clock in `crates/ui/app/src/realm/frame_clock.rs` |
| App view (`Measure`, `measure`, `view`) and the root layout (`Layout`) | `crates/ui/app/src/realm/app.rs`, `crates/ui/app/src/realm/layout.rs` |
| Interrupt order (`interrupt_action`, `Interrupter`) | `crates/ui/views/src/interrupt.rs` |
| Picker: Composer Pickers (`/`, `@`) and Modals (help, agents, models, modes, themes, providers; take the keys from the Screen) | `crates/ui/views/src/picker.rs`, `picker/composer_picker.rs`, `picker/modal.rs` |
| `UiMsg` (only `Tick`), `Id`, `RealmApp` (`NoUserEvent`: no custom user event) | `crates/ui/views/src/types.rs` |
| Prompt queue and ownership types (`PromptQueue`, `PromptHead`, `Owner`, `WaitingKind`; held by the Agent Store's prompts slice) | `crates/ui/store/src/agent/prompt_queue.rs`; the interrupt a prompt takes is `prompt_interrupt` in `crates/ui/views/src/interrupt.rs` |
| Child sessions and the Transcript | the children are the Agent Store's (`crates/ui/store/src/agent/children.rs`); the inspected child and the Transcript's Position are UI Store facts; `crates/ui/views/src/agents.rs` holds the pure picker rows and Agent Row order; the layout is in `crates/ui/components/src/transcript/` and `Position` in `crates/core/src/view_state.rs` |
| Theme | `crates/ui/components/src/theme.rs`; `colors` turns a `ThemeName` (`crates/core/src/config/theme_name.rs`) into colours; the active `ThemeName` is a UI Store fact that Views read in their draw and the Composer selects it too |
| Composer Store: each agent's draft (text, cursor, kind and argument hint) and Composer History, which is main's alone; every writer of a draft goes through it | `crates/ui/store/src/composer.rs` (`history.rs`) |
| TextEditor: the plain editing core the Composer, the prompt notes and find's query share | `crates/ui/views/src/text_editor.rs` |

## The Runtime holds no UI state

The root `Model` is gone (`docs/specs/2026-11-27-model-god-object/`). Add no `Runtime` fields for UI
state (the Stream Section is the one exception) and no `UiMsg` variants. State lives in the View that reads it, or in a store (the Agent
Store, the Composer Store, the UI Store) when the layout, the Screen, a step or another View
reads it too. The Runtime gets mount and frame wiring only.

## Checklist: add a View

1. Write the Selector: an O(1) `fn foo_props(agent, ui, ..) -> FooProps` that clones `imbl` vectors and `Arc`s and never walks the transcript; a scan goes through a `Memo` it is handed (as `activity_props` does with `SessionTurnMemo`). Implement `Same` for `FooProps` (`crates/core/src/identity.rs` has `same_vec`, `same_vec_by`, `same_map`).
2. Put derived rows in a `Memo` keyed by the props (and the width). Model it on `crates/ui/components/src/checklist.rs`; `crates/ui/views/src/mode_line.rs` is the smallest View.
3. Write the View (tuirealm `Component` and `AppComponent`): it holds `Shared<AgentStore>` / `Shared<UiStore>` handles, selects in `view`, and writes nothing in a draw except its own clamped state.
4. Lift a fact into the UI Store (a `UiState` field and a `UiAction`) only when the root layout or another View needs it. Otherwise keep it local.
5. Register its `Id` in `crates/ui/views/src/types.rs`, mount it, and draw it from the App view (`crates/ui/app/src/realm/app.rs`): wiring only, no new Runtime field.
6. Test with injected stores, a frozen clock and a ratatui buffer (see testing.md), plus "equal props do no rebuild".
7. Add any new term to `crates/ui/CONTEXT.md`.

## Checklist: add a Session-reacting step

1. Add a free function to `crates/ui/app/src/realm/steps.rs` that takes the previous root (`Option<&Session>`) and the new one and says whether the slice moved. Use `moved` with `Same`; use `PartialEq` for a reset key.
2. Call it from `steps::apply` in the right order, and make the step idempotent. The step acts by dispatching to stores; if it must remember something between frames, add it to the UI Store's turn state (`TurnState`), not to the Runtime.
3. Add a `UiHarness` test: publish, assert the step ran; publish an unrelated change and assert it did not run again.

## Checklist: add a key handler

1. The View whose Screen `keys` match handles the key in its `on`: it changes its own state or dispatches to the store it holds. Do not add a `UiMsg` variant: `UiMsg` is only `Tick`.
2. If the effect needs state another View owns, lift that state into a store both can reach instead of routing through the Runtime.
3. If the Agent must act, call the named Agent Store action (`submit`, `decide`, `set_setting`, ...); read the returned state's error where a draft must be kept. Never touch the Session.
4. Test the View through its stores and assert on commands sent and frames.

## Checklist: add or change a prompt

UI prompt (a question or approval panel):

1. Panels are Views in `crates/ui/views/src/` (`prompt.rs` has `PromptPanel`, `PromptTab` and `Arming`; `permission_prompt.rs` and `question_prompt.rs` are the concrete prompts, mounted directly; `config_prompt.rs` is the Config Prompt (`ConfigPrompt`, also mounted directly): five `PromptTab`s: four forms that send `Command::SetSetting`, and the MCP tab (`config_prompt/mcp.rs`), which reads the Agent Store and sends a reconnect, a setting or an answer; `permissions.rs` is the `/permissions` panel). Ownership is in `crates/ui/store/src/agent/prompt_queue.rs` (`Owner`, `PromptQueue`); hot selectors use `waiting_kind`, not `prompt_head`, which copies the head.
2. The prompt's arming and dwell are the prompt's own state, against the `Clock`.
3. Who has the keys is `Screen::keys`, derived in `crates/ui/store/src/screen.rs` (a prompt band, once shown, has the keys and replaces the Composer; there is no Ctrl-O handoff).
4. Outcomes leave as `Command`s; test the View through its stores with a scripted Session.

System prompt (model-facing text): modes are `crates/core/src/prompts/code.md` and `crates/core/src/prompts/plan.md`, loaded by `crates/core/src/prompt.rs` through `include_str!`; instruction files go through `crates/core/src/instructions.rs`. Prompts are glossary-bound (see `crates/agent/CONTEXT.md`); update tests in `crates/core/src/prompt.rs` when wording is asserted.
