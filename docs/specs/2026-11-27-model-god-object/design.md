# Delete the Model: components and stores

Follows the P3 refactor (bd `miso-7zfa.7`, merged to main), which extracted `Band`, `Pickers`, `Submission`, `Restorations`, `ReportedFailures` and `layout` from `src/ui/realm/model.rs` and made the theme a UI Store fact. Remaining follow-ups in `miso-7zfa.7.12` are absorbed by this spec. Amends [ADR-0014](../../adr/0014-react-style-components-stores-and-a-frame-tick.md).

## Problem

- `src/ui/realm/model.rs` is 2,065 lines and allowlisted over the 1000-line hard limit ([ADR-0003](../../adr/0003-type-driven-simplification-and-file-size.md)).
- It is the Elm hub ADR-0014 rejected. It holds the Composer, the prompt band, the pickers, the Stream Section and the child-agent views (`AgentViews`), and pushes state into their components: `set_calls`, `set_question`, `set_theme`, `write_composer`, `replace_composer`, `restyle_prompts_and_composer`. It draws the pickers itself (`render_picker_*`). `Model::handle` has about 40 `UiMsg` arms; about half of the Composer's messages are keys it forwards for the pickers, the Checklist and mode.
- Who has this problem: Miso developers. Changing the Composer, a prompt or a picker means editing the Model, and the Model's tests (about 6k lines in `src/ui/realm/model/tests/`) read its private state.
- ActivityRow, Checklist, StatusBar, ModeLine, AgentBlocks, Inspector and Permissions already select from the stores; the Composer, the prompts, the pickers and the Stream Section do not.

## Scope

**In scope**
- The Agent Store becomes the UI's whole agent client.
- A new Composer Store, with the Composer as a controlled input.
- A new Picker component.
- The Stream Section becomes a UI Store slice.
- `AgentViews` is deleted and its state split between the stores and the Inspector.
- The Model is deleted and replaced by a Runtime, an App view and free step functions.
- The ADR-0014 amendment, and glossary (`CONTEXT.md`) updates in the PR that introduces each term.

**Out of scope**
- Any visible behaviour change.
- ADR-0015 daemon work (this design keeps that swap inside the Agent Store, but does not start it).
- New features; redesigning the git probe.

**Base:** main after the P3 refactor (`6cce0b8`). This spec deletes or moves most of what P3 extracted.

## User Stories

- **US-1 (must) Components own their state.** As a developer, I want each component to select from the stores and dispatch its own actions, so that changing a component never means editing a root object.
  - Given the Composer, the Picker, the Approval, Question and Config prompts, and the Inspector, when they draw, then they read only stores and their own local state.
  - No root, step or store calls a mounted component's setters; a component may drive private helpers and owned sub-widgets (PromptPanel, TextEditor) from its own selectors. `write_composer`, `replace_composer`, `restyle_prompts_and_composer` and `render_picker_*` no longer exist.
- **US-2 (must) The Agent Store is the agent client.** As a developer, I want all Agent traffic and in-flight state behind the Agent Store, so that the ADR-0015 client swap changes only that store.
  - `submit`, `cancel`, `decide`, `reply`, `set_mode`, `set_model` and `ack_restoration` are Agent Store actions; nothing else builds and sends a `Command`. (The Permissions panel's rule Commands and Config's `SetSetting` become Agent Store actions too.)
  - Awaiting submission, pending model, waiting prompts, the sent set and child agents live in the Agent Store.
- **US-3 (must) Stores never call stores.** As a developer, I want every store to be a leaf, so that a `Shared` (`RefCell`) double borrow is impossible by construction.
  - No store holds a handle to another store. Components and steps fan out to several stores.
  - ADR-0014 is amended in PR 1.
- **US-4 (must) No visible behaviour change.** As a user, I see no difference. These stay covered:
  - Prompt precedence: the head Waiting Session's approvals come before its question, and either beats Config.
  - A prompt appearing where none was shown closes an open picker (it stays closed). An approval replacing anything that was not an approval collapses the Checklist; a question never does.
  - A question declined while the Agent is gone stays hidden, so Ctrl-C can reach exit.
  - Prompt tabs, scroll and arming survive republishes; question drafts drop on a new Session.
  - Exit confirmation arms and confirms as today; any draft edit cancels it. Checklist toggle, paging and scroll reset.
  - An accepted submit clears the draft only if it is unchanged, and records it in Composer History.
  - Restorations are merged ahead of the draft after a settle or failure, inserted once, and acknowledged.
  - Interrupt order: the prompt, then active work, then the draft, then exit; a prompt not yet drawn acts like the Composer.
  - Built-ins open Config, Permissions or a picker, or quit.
  - Agent blocks, hiding a child, and the inspector.
  - A pending model pick survives a handled error; preparation-failure and error notices; hold release; Tick merging.
  - Accepted differences:
    - While browsing the Command Picker, the cursor sits before the separator space, and no extra space is added before a rest that already starts with whitespace.
    - An over-limit @ insert shows no limit line.
    - A restoration landing while a picker is open is dropped at once.
    - Newlines pasted after @ are ignored.
    - A modal filter works at the input limit.
    - Opening / on a recalled history entry leaves browsing.
    - A picker requested by a bare / submission opens on the next event.
    - A key in the frame after an unopenable modal request is dropped.
- **US-5 (must) No Model.** `src/ui/realm/model.rs` is deleted and removed from `scripts/file-size-allowlist`. Each new file should be under 500 lines.
- **US-6 (should) Four stacked PRs.** Each piece is its own PR, based on the previous piece's branch and merged in order, green on `make lint` and `make test`.

## Constraints

- tuirealm components are retained and flat: mounted by `Id`, with no component tree. Focus is `app.active`.
- The 16 ms frame tick, `Same`-gated named steps and the "draw writes nothing but its own clamp" rule of ADR-0014 stand.
- Sessions change only by copy-on-write; change detection is by pointer ([ADR-0012](../../adr/0012-change-detection-by-structural-sharing.md)).
- Stores are `Shared<S>` handles (`Rc<RefCell<_>>`), pull-based, with no subscriptions (ADR-0013, ADR-0014).
- The 1000-line hard limit and 500-line target per file (ADR-0003).
- The UI never imports providers (ADR-0008).

## Context

| Concern | Existing solution | Decision | Current requirement |
|---|---|---|---|
| Draft text, cursor, `CursorPlacement` | Composer `TextArea`; Model writes it via `write_composer`/`replace_composer` from pickers, history, restorations and settle | modify → Composer Store | Six writers: shared state |
| Argument hint, theme, limit error | Composer fields; hint set by `Submission::edited`, theme pushed by `restyle_prompts_and_composer` | modify → hint in Composer Store; theme selected from the UI Store | Remove pushes |
| Composer `locked` | kept in sync with `UiState.awaiting` by `Submission` | delete → derived from awaiting | One source of truth |
| Composer History | `Submission.history` (`composer_history.rs`) driven by the Model | modify → Composer Store | Rules tested at the store |
| Restorations | `Model.restorations`, `insert_`/`flush_restorations` | modify → a step calls Composer Store `restore` then Agent Store `ack_restoration` | Upward flow pulled in a step |
| Submission in flight, settle | `UiState.awaiting`, `Submission`, `apply_submission`, `finish_accepted_submission` | modify → Agent Store (awaiting, settle match); Composer Store `settle`; built-in outcomes in a step | Agent client owns in-flight state |
| Prompt queue, sent set | `UiState.prompts` (`PromptQueue`, `prompts.rs:142`), `Model::decide`/`reply_to_question` | modify → Agent Store | Order is history the Session does not state |
| Shown prompt, rows | `Band.held`, `Band.band`, `publish_rows` | delete → derived (the head's approvals, then its question, else Config if open); rows via `Measure` | Screen, layout, gates |
| Prompt payloads | pushed by `Band` into the prompt components | modify → prompts select from the Agent Store | Remove pushes |
| Config / Permissions open | mount state plus `Band.config` | modify → UI Store flags | Screen input; one source of truth |
| Pickers | `model/pickers.rs`, drawn by `render_picker_*` in `Model::view`; keys forwarded by the Composer through `PickerRoute` | modify → Picker component with focus; UI Store picker slice | A picker is a component |
| File search | `Pickers` worker, results via `UiMsg::FileReferenceSearchFinished` | modify → Picker-local, drained on Tick | Only the Picker reads it |
| `AgentViews` | Model-held `Shared` (`agents.rs:167`), ADR-0014 / miso-n7i6.45 | delete → children, launch order, delivered in Agent Store; hidden, inspected in UI Store; scroll Inspector-local | No Model-held state |
| Stream Section | `Shared<StreamSection>` (`views/stream_section.rs:70`), synced by `Model::commit_stream_section` | modify → UI Store `stream_section` slice | Rendering and scrollback position are UI facts |
| `root_needs_tick` | Model field | modify → folded into the Stream Section memo | Only the stream plan reads it |
| Interrupt | `Model::interrupt` reaching band, queue, Composer, awaiting | modify → pure `interrupt_action` | Tested through inputs and outputs |
| Mode and model getters | `current_mode`, `current_model_name` duplicate ModeLine/StatusBar selectors | modify → shared selector functions | Remove duplication |
| Layout heights | `Shared<Composer>` line count, `Band.published_rows`, Shared Checklist/AgentBlocks views | modify → `Measure` trait on mounted components | Layout without Model-held state |
| `layout::measure` | pure (`model/layout.rs`) | reuse | Layout |
| Screen | derived (`store/screen.rs`) | reuse, reading new store fields | Focus and base |
| Named steps | `steps.rs` predicates; step bodies on the Model | modify → free functions over stores | No Model |
| Run loop, terminal, git probe | Model | modify → Runtime | No Model |
| Size, phase, theme, git, checklist, exit | UI Store | reuse | Already shared |

Gotchas:
- Rewriting the Composer text drops focus today (`model.rs:1024`); the controlled-input resync must keep focus.
- The interrupt has a "prompt not drawn yet" case (`Band::drawn`, `prompt.rs:295`): a Ctrl-C queued in the same frame a prompt appears acts like the Composer's.
- Settle must run before restorations (`model.rs:666`), so restored text lands ahead of an already-cleared draft.
- `pending_model` reconcile is level-triggered (`steps.rs:165`, `:187`).

## Architecture

### The rule

State goes in a store only if someone besides its owner reads it: the layout, the Screen, a step or another component. Otherwise it is component-local. Stores are leaves: no store holds or calls another. A component, a step or the Runtime that needs to change two stores calls each in turn.

### Stores

| Store | Holds | Actions | Notes |
|---|---|---|---|
| **Agent Store** (`src/ui/store/agent.rs` + `agent/` by slice) | pinned root Session, agent gone, awaiting submission, pending model, waiting prompts (ordered) + sent set, child agents (launch order, delivered results) | `submit`, `cancel`, `decide`, `reply`, `set_mode`, `set_model`, `ack_restoration`, permission rule and setting Commands | The UI's agent client. Gated steps (not the per-frame pin) update waiting prompts and child agents when their slice moves. Also holds the dismissed-question set, per-item failure text (including failures the UI makes when the Agent is gone) and restoration bookkeeping (buffered while awaiting, inserted set). `decide` accepts only open calls of the head, scoped to the head's owner; `reply` only the open question. A rejection or failure reported in the Session clears its sent mark. Knows nothing about width, theme or lines. |
| **UI Store** (`src/ui/store/ui.rs`) | size, phase, theme, git, checklist expanded, exit armed, quit, Config open, Permissions open, picker (open request: kind, optional provider list, counter; navigation requests from the Composer), Checklist page requests, Config (`Option<providers>`), hidden children, inspected child, `stream_section` | reducer actions per fact; `stream_section.commit(session, insert)` | `stream_section` is the existing `StreamSection`, unchanged, with `root_needs_tick` folded into its memo. Selectors `live_tail`, `live_line_count`. |
| **Composer Store** (`src/ui/store/composer.rs`, new) | draft `Arc<str>` + cursor, Composer History, argument hint | `edit`, `write(text, placement)`, `clear`, `older`, `newer`, `settle(accepted)`, `restore(text)` | Owns the history rules and "clear only if unchanged". Selector `line_count` for layout. The `SkillCatalog` for the hint is given at construction. |

### Components

| Component | Selects | Dispatches | Local state |
|---|---|---|---|
| Composer (controlled input) | Composer Store (draft, cursor, hint); Agent Store (awaiting → locked); UI Store (theme) | Composer Store `edit`; Agent Store `submit` then Composer Store (on Enter); UI Store (open picker, checklist); Agent Store `set_mode` | plain text editor, blink, the draft `Arc` it last synced |
| Picker (new) | UI Store (picker, hidden, theme); Agent Store (model, mode, children) | UI Store (close, hidden, inspected); Composer Store (`write` for preview, insert, restore); Agent Store (`set_model`, `set_mode`, and `send_submission` for built-ins and submits) | query (read from the draft token for inline pickers), selection, rows, `FileSearch` worker and receiver |
| Approval, Question | Agent Store (waiting prompts); UI Store (theme) | Agent Store (`decide`, `reply`, `cancel`) | tabs, notes editors, arming |
| Config | Agent Store (settings); UI Store (theme) | Agent Store (setting); UI Store (theme, close) | panel drafts |
| StreamSection | UI Store `stream_section.live_tail` | — | — |
| Inspector | Agent Store (child Session); UI Store (inspected, phase) | Agent Store `cancel`; UI Store (close, switch child) | scroll |
| ActivityRow, Checklist, StatusBar, ModeLine, AgentBlocks, Permissions | unchanged, reading the moved fields from their new store | unchanged | unchanged |

- **Plain text editor.** The editing core (TextArea, cursor, paste limits) is extracted from the Composer and shared with the prompt notes, which stay plain text with no pickers.
- **Controlled Composer.** Each keystroke edits the editor and dispatches `edit`. When the Composer Store's draft `Arc` is not `ptr_eq` to the one the Composer last synced, another writer changed it, so the Composer resets its editor to the store's text and cursor. It checks at the start of handling a key as well as when drawing, so a key never edits stale text. No revision counter.
- **Exit confirmation** records the draft `Arc` it was armed on and counts as armed only while the draft is still that `Arc`, so any draft change cancels it without a fan-out.
- **Picker keys.** A picker opens through a UI Store open request; the Picker sets itself up in `on`, never in its draw. Modal pickers (model, mode, theme, agents, providers) take focus from the derived Screen. Inline pickers (`/` and `@`) leave focus with the Composer, which keeps editing the draft and forwards Up, Down, Enter, Esc, Ctrl-N and Ctrl-P as UI Store navigation requests; the Picker reads its query from the draft token at the Composer Store cursor. `PickerRoute` and the Model's picker messages go.
- **Prompts** select their head through a value memo and call their setters only when it changes, so tabs, scroll and arming survive republishes. The Question prompt reads its failure text from the Agent Store and drops drafts when the root Session id changes.
- **Checklist** resets its own scroll when the todos, the settled count or its expansion change; paging is a UI Store request. Config and Permissions are mounted once and reset their drafts when opened.
- **Interrupt.** `interrupt_action(&AgentStore, &UiStore, &ComposerStore) -> InterruptAction` is a pure function. The focused component calls it on Ctrl-C or Esc and carries out the result: deny or cancel its own prompt call, cancel active work, clear the draft, or arm or confirm exit.
- **Measure.** `trait Measure { fn desired_height(&mut self, width: u16) -> u16; }` on the Composer, the prompts, the Picker, the StreamSection, the Checklist and the Activity Row. AgentBlocks fills what the layout can spare, so it has an inherent `budgeted_height(width, budget)` that the layout closure calls.

### Runtime, steps and App view

- **Runtime** (`src/ui/realm/run.rs`) owns the terminal, the tuirealm Application, the store handles, the clock, the previous root Session, the git probe schedule and the background channel. Each 16 ms frame:
  1. write size and phase to the UI Store; drain background results (git);
  2. the Agent Store pins the root Session;
  3. run the steps;
  4. derive the Screen and set focus;
  5. `stream_section.commit(session, terminal.insert_history)`, unless inspecting;
  6. draw via the App view.
  After every polled event, even one that returns no message, it re-derives the Screen and sets focus, so a key typed before the next frame reaches the right component. Ticks that pile up behind a slow frame are merged into it. The Runtime holds no UI state. Quit is the UI Store `quit` flag.
- **Steps** (`src/ui/realm/steps.rs`) are free functions `(previous, &Session, &stores)`, each gated on its slice as today, in this order:
  1. new Session → reset the stores' per-Session state (Agent Store prompts and children; UI Store hidden and inspected children);
  2. submission settled → Composer Store `settle`; built-in outcome → UI Store (open Config, Permissions or a picker; quit);
  3. restorations pending, run when restorations moved, a submission settled or failed this frame, or the Agent closed → Composer Store `restore`, then Agent Store `ack_restoration`;
  4. shown prompt none→some → UI Store close picker; an approval replacing a non-approval → collapse Checklist;
  5. error and pending-model reconcile;
  6. release hold.
- **App view** (`src/ui/realm/app.rs`) is a pure layout function: read the Screen, ask the mounted components for `desired_height` through typed access, run `layout::measure`, and call `app.view` per `Id`. Full-screen bases (Inspector, Permissions) and the fill-frame prompt route as today.
- `UiMsg` narrows to `Tick` and background results. `Model::handle` is deleted.

### Testing

- **Store tests carry the rules.** Dispatch actions, assert through selectors. The Agent Store uses a fake Agent: submit, then assert the Command sent and awaiting; publish a Session, then assert waiting-prompt order, sent marks and child launch order.
- **`interrupt_action`** has its own table test.
- **Component tests are thin.** A key produces the right store action; the draw shows store state.
- **Runtime tests** cover only cross-component wiring: a prompt arriving closes the picker and collapses the Checklist; settle clears an unchanged draft; built-ins open their panels; layout and focus.
- Each PR ports the Model tests for its piece in `src/ui/realm/model/tests/` down to store tests, so no behaviour loses cover in between.

## API Design

No external API, wire, protocol or storage change. The internal contracts are the store actions and selectors above, the `Measure` trait and the `InterruptAction` enum. Events: none new; `UiMsg` loses its component-intent variants.

## Data Model

No schema or Session change and no migrations. In-memory state moves between owners as listed in Context.

## Delivery

Four stacked PRs, each based on the previous one's branch and merged in order:

1. **ADR-0014 amendment + the Agent Store as agent client.** Amend ADR-0014 (dated note): stores never call stores; the store-or-local rule; no root Model; the Composer as a controlled input; the Agent Store as the agent client; reverse the `AgentViews` decision; narrow `UiMsg`. Move awaiting, pending model, the prompt queue and sent set, and `AgentViews` into the Agent Store and UI Store; prompts select their payloads and dispatch `decide`/`reply`; delete `Band`.
2. **Composer Store + controlled Composer.** History, restorations, settle and the argument hint; delete `Submission` and `Restorations`.
3. **Picker component.** UI Store picker slice, focus, file search; delete `Pickers` and `render_picker_*`.
4. **No Model.** Stream Section into the UI Store `stream_section` slice; Runtime, App view and step functions; `interrupt_action`; delete `model.rs` and its allowlist entry.

Glossary: the Agent Store entry grows, and Composer Store and Picker are defined, in `src/ui/CONTEXT.md`, each in the PR that introduces it.

## Trade-offs

- **Small stores plus component-local state over one big UI Store.** Each store has one reason to change; local state stays where it is read. Cost: components hold several handles.
- **The Agent Store as the whole agent client over a separate Prompt Store.** Prompts, submissions and child agents are all "what the UI knows about the Agent"; it keeps the ADR-0015 swap to one store. Cost: it is the largest store, split by slice into files.
- **Stores never call stores over "downward only".** One rule with nothing to police; a `RefCell` cycle cannot be written. Cost: submit is two calls in the Composer.
- **A controlled Composer over a write inbox.** Other writers write the store directly and the draft is selectable. Cost: a resync check each draw and a keystroke dispatch.
- **Deleting the Model over a thin Model.** Nothing remains that would attract state again. Cost: three new modules (Runtime, App view, steps) to wire.
- **The Stream Section as a UI Store slice over a new Stream Section Store.** It renders at UI width and theme and tracks scrollback, which are UI facts; the existing type moves unchanged.
- **Modal pickers take focus; inline pickers stay with the Composer.** Modal pickers own their keys; inline pickers keep the Composer's text editing instead of re-implementing it. Cost: the Composer forwards navigation keys through the UI Store.
- **Known limitation:** components draw from several stores, so a test of one component needs real stores and a fake Agent.

## Open Questions

- None blocking. The exact file split of the Agent Store by slice is settled in PR 1.
