# UI components

Convention (ADR-0014, a convention not a trait): `State` (owned, never mirrored) + `Props` (selector output) + `Msg` + `update(&mut State, &Props, Msg)` + a draw that never changes `State`. A draw returns a report of what it showed; the loop dispatches `UiMsg::Drawn(report)`. Full how-to: `docs/ui-architecture.md`. ADR-0014 is Proposed and the `Drawn` report is still being migrated in, so check the code for how far it has landed.

## Where pieces live

| Piece | Path |
| --- | --- |
| `View` trait, `Component<V>` (`set_props`, `draw`, `view`) | `src/ui/component/view.rs` |
| `WatchPort` (publish to `AppEvent`) | `src/ui/component/watch_port.rs` |
| `ScrollList` | `src/ui/component/scroll_list.rs` |
| Typed views | `src/ui/views/` (`checklist.rs` is the worked example; also `mode_line.rs`, `status_bar.rs`, `activity.rs`, `stream_section.rs`, `agent_blocks.rs`, `inspector.rs`, `permissions.rs`) |
| Model, `update`, selectors (`checklist_props`, `status_props`, `mode_line_props`), `sync_*` | `src/ui/realm/model.rs` |
| `UiMsg`, `AppEvent` | `src/ui/realm/types.rs` |
| `SessionDelta` | `src/ui/realm/model/session_delta.rs` |
| Key forwarders and tuirealm mounts | `src/ui/realm/components/` (`global_events.rs`, `prompt.rs`, `permissions.rs`, `composer.rs`) |
| Prompt ownership | `src/ui/realm/prompts.rs` |
| Theme | `src/ui/theme.rs` |

## Checklist: add a view

1. Define `FooProps` (`Clone`) holding only selector output plus UI state that shapes the draw; implement `Same` with `same_vec`, `same_vec_by`, `same_map` or `==` (`src/identity.rs`).
2. Implement `View for FooView` (`type Props`, `update`, `render`). `update` derives data and drops memos; `render` reads state and props and never writes state. Model it on `src/ui/views/checklist.rs`; `mode_line.rs` is the smallest example.
3. Add a selector `Model::foo_props` in `model.rs`. It must be O(1): clone `imbl` vectors and `Arc`s, never walk the transcript.
4. Hold `Component<FooView>` on the Model, call `set_props(self.foo_props())` where the others do (see `activity_view.set_props(self.activity_props())` in `Model::view`; `sync_checklist` is an exception that writes Model state inside `view()` and stays until T18), and draw it from `Model::view`.
5. Register it in `src/ui/views/mod.rs`.
6. Add a test: props in, buffer text out (see testing.md), plus "equal props skip update".
7. Add any new term to `src/ui/CONTEXT.md`.

## Checklist: convert stateful UI

1. List every piece of state the UI keeps; give each exactly one owner (the view, or a Model field when several places read or write it).
2. Move anything mirrored from the Session into a selector; delete the mirror.
3. Move any write done inside a draw into `update`: have the draw return a report, apply it via `UiMsg::Drawn`.
4. State that exists only sometimes becomes `Option<State>`, not a flag plus a default.
5. Prove it with a harness test: draw twice gives the same buffer and unrelated publishes leave the state alone.

## Checklist: add a key handler

1. Add a `UiMsg` variant in `src/ui/realm/types.rs` only when needed; keep today's `*Key(KeyEvent)` routing and map key to message inside the component's module. No `UiMsg::<Component>(Msg)` wrappers.
2. Handle it in `Model::update`. The handler must be idempotent: `AgentInspector` also receives user events.
3. If the Agent must act, send a `Command` with `send_agent_command_or_error`; do not touch the Session.
4. Test through `UiHarness::key` and assert on commands sent and frames.

## Checklist: add or change a prompt

UI prompt (a question or approval panel):

1. Panels live in `src/ui/realm/components/` (`prompt.rs` has `PromptPanel`, `PromptTab`, `PanelOutcome`, `PromptKeys`; `permissions.rs` has `PermissionsKeys`; `permission_prompt.rs`, `question_prompt.rs` are the concrete prompts). Ownership is in `src/ui/realm/prompts.rs` (`Owner`).
2. Do not arm timers or dwell in `view()`; apply the drawn report in `update` (miso-tksp).
3. Outcomes leave as `Command`s; test through `UiHarness` with a scripted Session.

System prompt (model-facing text): modes are `src/prompts/code.md` and `src/prompts/plan.md`, loaded by `src/prompt.rs` through `include_str!`; instruction files go through `src/instructions.rs`. Prompts are glossary-bound (see `src/agent/CONTEXT.md`); update tests in `src/prompt.rs` when wording is asserted.
