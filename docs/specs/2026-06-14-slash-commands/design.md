# Slash Commands

Status: draft for review

## Problem

Miso currently sends every non-empty Composer submission to the Agent as a user message. Users need command-style controls for common UI and session actions without sending those controls to the model.

Slash commands should provide a discoverable command surface in the terminal UI. Typing `/` should show available commands, `?` should show help, and selected commands should execute typed actions such as creating a new Session, quitting, changing Model, and changing Theme.

## Scope

**In scope:**
- Typing `/` at the start of the Composer opens a command list in the UI.
- Typing `?` opens a help menu.
- `/help` opens the same help menu as `?`.
- `/clear` creates a new Agent-owned Session.
- `/quit` exits Miso.
- `/exit` aliases `/quit`.
- `/model` opens a model selector and updates the Session call settings.
- `/theme` opens a theme selector and updates the live UI Theme.
- One shared command registry backs execution, slash list, and help.
- Picker and help rendering use Ratatui `List` and `ListState` patterns.
- The registry shape supports future automatic skill and custom command registration.

**Out of scope:**
- Loading skill or custom command files.
- Prompt-template slash commands.
- Shell interpolation or command substitution.
- Persisting selected Model or Theme to config.
- Model discovery from remote APIs.
- Rich modal systems beyond list-style menus.
- Changes to the existing project-scoped Session persistence design beyond invoking the current Agent/runtime persistence boundaries.

## User Stories

**US-1: Discover commands from the Composer**
- As a user, I want typing `/` to show slash commands, so that I can discover available actions.
- Given the Composer starts with `/`, when the command picker opens, then I can move through commands and choose one from the UI.
- Priority: must.

**US-2: Open help without leaving the UI**
- As a user, I want `?` to open help, so that I can learn available commands and controls in place.
- Given the Composer is empty, when I type `?`, then a help menu opens instead of enqueueing a user turn.
- Priority: must.

**US-2a: Discover help from the slash list**
- As a user, I want `/help` to exist as a slash command, so that help is discoverable from the command picker.
- Given I select or submit `/help`, when the command resolves, then the same help menu opens as the `?` shortcut.
- Priority: must.

**US-3: Start a fresh Session**
- As a user, I want `/clear` to create a new Session, so that I can start fresh without restarting Miso.
- Given I run `/clear`, when the command executes, then the Agent replaces the active Session with a new empty Session using the current call settings.
- Priority: must.

**US-4: Exit from the command surface**
- As a user, I want `/quit` to exit, so that the command surface matches terminal agent expectations.
- Given I run `/quit`, when the command executes, then Miso exits cleanly.
- Priority: must.

**US-5: Change the active Model**
- As a user, I want `/model` to allow me to select a Model, so that future provider calls use that Model.
- Given I run `/model`, when I select a Model from the picker, then the Agent updates the active Session settings.
- Priority: must.

**US-6: Change the active Theme**
- As a user, I want `/theme` to allow me to select a Theme, so that I can change the UI appearance at runtime.
- Given I run `/theme`, when I select a Theme from the picker, then the UI redraws with the new Theme.
- Priority: must.

## Constraints

- The Agent owns the canonical `Session`.
- The UI renders a `Session Projection`; slash UI state must not become transcript or session state.
- The Composer should stay input-focused and side-effect-free.
- The `Model` remains the place where UI messages become side effects.
- Native scrollback and viewport behavior must remain unchanged.
- The command list and dispatcher must share one registry to avoid drift.
- The help menu is an informational surface intentionally shared by `?` and `/help`; it does not need to enumerate the registry.
- Only exact registry matches are treated as slash commands; unknown slash input falls through as ordinary user text.
- `?` help activation applies only when the Composer is empty in v1, so ordinary text entry is preserved.

## Context

### Existing Miso Input Flow

The current submit path is narrow and stable:

- `Composer` converts plain Enter into `UiMsg::SubmitComposer(text)`.
- `Model::submit_composer` validates non-empty text, sends `Command::Enqueue(UserMessage::new(text))`, clears the Composer, and updates UI turn state.
- The Agent protocol currently supports only `Enqueue` and `Cancel`.

This makes `Model::submit_composer` the right seam for slash parsing and dispatch. UI-local commands can be handled entirely in the `Model`. Agent-affecting commands need explicit `Agent Command` variants rather than encoding slash behavior as ordinary user text.

### Existing Session and Settings Model

The Agent-owned `Session` already carries:

- a unique `Session` id;
- the durable `log`;
- the queued user messages;
- mutable per-call `settings`, including `model` and `reasoning_effort`.

That means `/clear` should replace the active `Session` while preserving current `settings`, and `/model` should update `Session.settings.model` for future provider calls.

The same session-local rule applies to `/model`: the selected Model affects future provider calls in the active Session, is preserved across `/clear`, and is not written back to startup `Config` in v1.

### Existing Theme Model

The UI currently resolves theme names through `src/ui/theme.rs` and supports:

- `default`;
- `catppuccin`.

Theme changes are UI-local. A runtime theme change should update the live `UiTheme`, refresh relevant component styling, and redraw the Viewport without involving the Agent.

The same runtime-only rule applies to `/theme`: the selected Theme is not written back to `Config` in v1 and is not tied to the Agent-owned `Session`.

### Existing View Layout

The main draw closure currently renders only three visual regions:

- `Stream`;
- `Composer`;
- `Status`.

This is important for the picker design: picker surfaces can replace the `Status` area inside the existing draw closure after those base components render. They do not need to become `tui-realm` components and must not affect Session Projection or Native Scrollback.

### Reference Findings

**Codex** provides the strongest Rust reference for Miso:
- a tiny pure parser for `/name rest`;
- a registry that separates command metadata from dispatch;
- bottom-aligned list rendering backed by the same catalog used for execution;
- explicit command parsing rules and alias-aware dispatch.

**OpenCode** provides the best future-facing catalog shape:
- unified command metadata with `name`, `description`, `source`, and execution hints;
- one catalog that can later merge built-ins, skills, and custom commands.

**Zerostack** validates the picker UX, but also shows the drift risk when the picker list, help text, and dispatcher are maintained separately.

### Ratatui List Reference

The Ratatui `List` example at `https://ratatui.rs/examples/widgets/list/` is the right rendering primitive for v1 picker menus. It demonstrates:

- `ListState` for selection state;
- keyboard-driven movement with up and down navigation;
- highlight styling and symbols;
- stateful widget rendering inside a normal Ratatui draw pass.

Miso should use that pattern rather than inventing a custom list widget.

## Approaches Considered

### Approach A: Minimal Built-In Commands Without Interactive Picker

Parse submitted `/command` text in `Model::submit_composer` and execute built-ins directly.

**Pros:**
- Lowest implementation cost.
- Minimal UI state changes.

**Cons:**
- Fails the explicit UX requirement that `/` should show commands in the UI.
- Makes `/model` and `/theme` awkward because they need secondary selection flows.
- Pushes future picker work into a later refactor.

**Complexity:** Low-medium.

### Approach B: Registry Plus Command Picker

Introduce one command registry plus picker state, render the visible menu with Ratatui `List`, and dispatch typed outcomes from parsed slash commands.

**Pros:**
- Matches the requested UX.
- Keeps one source of truth for command list, help, and dispatch.
- Supports future automatic skill and custom command registration.
- Fits Miso's current separation between UI state and Agent-owned Session.

**Cons:**
- Requires picker state and keyboard routing changes.
- Requires Agent protocol expansion for `/clear` and `/model`.

**Complexity:** Medium.

### Approach C: Full OpenCode-Style Command Service Now

Build built-ins plus file-based and skill-based command registration immediately, including prompt-template execution.

**Pros:**
- Closest to the eventual full command system.
- Avoids revisiting registry shape later.

**Cons:**
- Pulls custom command loading and execution into v1.
- Introduces command-template and security surface area before the core slash flow exists.
- Too broad for the current feature.

**Complexity:** High.

**Recommendation:** Approach B.

Approach B satisfies the required UX now while keeping the registry shape ready for future skill and custom command registration. It also avoids pulling template-command execution into the first iteration.

## Architecture

### Design Summary

The slash system should be a small UI-focused functional core plus a thin effectful edge:

- Pure parser logic turns Composer text into slash parse results.
- Pure registry logic provides command metadata for picker, help, and dispatch lookup.
- Pure picker state logic handles filtering, selection, and visible rows.
- The `Model` interprets typed outcomes into UI-local actions or `Agent Command`s.
- The Agent loop handles `NewSession` and `SetModel` as explicit protocol operations.

This keeps most complexity behind small interfaces and preserves the existing UI-to-Agent seam.

### Functional Core

Add a new `src/ui/realm/slash/` module with small pure units.

Suggested structure:

```text
src/ui/realm/slash/
  mod.rs
  parser.rs
  registry.rs
  picker.rs
  dispatch.rs
```

`parser.rs`:
- parse a leading slash command of the form `/name rest`;
- distinguish empty slash, recognized name, and non-slash text;
- avoid treating leading-whitespace `/` text as a command.

`registry.rs`:
- define built-in command metadata;
- expose one list for command picker and dispatcher;
- provide exact lookup, alias resolution, and prefix filtering;
- leave room for future skill and custom command sources.

`picker.rs`:
- hold list-state data such as selected row and query;
- implement `select_next`, `select_previous`, `filter`, and close/reset behavior;
- stay independent of Ratatui rendering.

`dispatch.rs`:
- map parsed command names to typed outcomes;
- resolve exact command names and aliases explicitly;
- keep dispatch independent from actual side effects.

### Effectful Edge

The `Model` remains the effectful edge for UI interaction.

Responsibilities:
- detect when `/` should open the command picker;
- detect when `?` should open help;
- render picker surfaces in the `Status` area;
- route picker selections into typed outcomes;
- send explicit `Agent Command`s when needed;
- apply runtime theme changes locally.

The Agent loop remains the effectful edge for Agent-owned session mutation.

Responsibilities:
- create a fresh `Session` on `/clear`;
- update `Session.settings.model` on `/model`;
- preserve streaming semantics for in-flight work.

### Command Registry

Use one registry item shape for v1.

```rust
struct SlashCommand {
    id: SlashCommandId,
    name: &'static str,
    aliases: &'static [&'static str],
    description: &'static str,
    source: SlashCommandSource,
    available_while_streaming: bool,
}

enum SlashCommandId {
    Help,
    Clear,
    Quit,
    Model,
    Theme,
}

enum SlashCommandSource {
    Builtin,
    Skill,
    Command,
}
```

V1 registry contents:
- `/help`;
- `/clear`;
- `/quit`;
- `/model`;
- `/theme`.

V1 aliases:
- `/exit` resolves to the canonical quit command.

The registry should be the source of truth for:
- slash command picker rows;
- help menu rows;
- exact command lookup for dispatch;
- alias resolution.

### Picker State

Use one picker state shape with mode-specific contents.

```rust
enum PickerKind {
    Commands,
    Help,
    Models,
    Themes,
}

struct PickerState {
    kind: PickerKind,
    query: String,
    selected: usize,
}
```

Behavior:
- `Commands` picker opens from `/`;
- `Help` picker opens from `?` or `/help`;
- `Models` picker opens from `/model`;
- `Themes` picker opens from `/theme`.

### Dispatch Outcomes

Keep dispatch typed and small.

```rust
enum SlashOutcome {
    OpenPicker(PickerKind),
    NewSession,
    Quit,
    SetModel(String),
    SetTheme(String),
    ShowError(String),
}
```

This avoids sentinel strings and keeps the `Model` logic explicit. Unknown slash input does not produce a `SlashOutcome`; it falls through to ordinary user-text submission.

### Agent Protocol Additions

Expand the existing command protocol with explicit session-setting actions.

```rust
enum Command {
    Enqueue(UserMessage),
    Cancel,
    NewSession,
    SetModel(String),
}
```

`NewSession`:
- replaces the active `Session` with a new empty `Session`;
- preserves the current `Session.settings`.

`SetModel`:
- updates `Session.settings.model`;
- affects future provider calls only.

### UI Rendering

The picker should render as a transient replacement for the `Status` area inside the existing draw closure after rendering:

- `Stream`;
- `Composer`;
- `Status`.

Use Ratatui `List` and `ListState` directly in the picker draw path. The picker does not become a `tui-realm` component because:

- it is transient UI state, not part of Session Projection;
- it should not affect Native Scrollback planning;
- it needs direct control over selection rendering and highlighted rows.

The picker should replace the `Status` area below the `Composer`, growing to a capped multi-row list surface when active.

### Input Routing

There is one important keyboard-routing change: the `Composer` currently consumes arrow keys, Enter, Tab, and character input itself. An interactive picker needs a way to intercept keys while active.

V1 should keep the Composer mostly side-effect-free but allow picker-aware message emission. While a picker is active, the picker owns typed input and selection keys rather than the Composer draft.

Two acceptable implementations fit this design:

- the `Model` intercepts relevant keys before normal Composer handling when a picker is active; or
- the `Composer` emits picker-oriented `UiMsg`s while the picker is active, without executing commands itself.

The chosen implementation should preserve the rule that components emit messages while the `Model` performs side effects.

## UI Design

### Slash Command Picker

Typing `/` at the start of the Composer opens the command picker. Slashes in paths, URLs, or ordinary text remain normal input.

Behavior:
- the list shows built-in commands with short descriptions;
- up and down move selection;
- Enter selects the highlighted item;
- Esc closes the picker;
- character input filters the visible rows;
- Backspace updates the filter;
- the picker closes once the submitted command is resolved or cancelled.

Selecting a command can either:
- execute immediately for `/help`, `/clear`, and `/quit`; or
- open a secondary picker for `/model` and `/theme`.

### Help Menu

Typing `?` with an empty Composer opens help. Selecting or submitting `/help` opens the same help menu.

The help menu is an informational shortcut surface. `?` and `/help` are two entry points to the same read-only help content in v1.

### Model Picker

`/model` opens a model picker.

V1 model list should be static and minimal, derived from built-in configured choices rather than remote discovery. It must include the currently active or configured model even if that model is not part of the built-in defaults.

Selecting a model sends `Command::SetModel(selected_model)`.

The picker should visibly mark the current active Model.

### Theme Picker

`/theme` opens a theme picker.

V1 theme list:
- `default`;
- `catppuccin`.

Selecting a theme updates the live `UiTheme`, refreshes component styles, and redraws the Viewport.

The picker should visibly mark the current active Theme.

## API Design

There is no external API for this feature. The relevant internal contracts are the UI message flow and Agent command protocol.

Internal contracts:

```rust
enum UiMsg {
    SubmitComposer(String),
    ComposerChanged(usize),
    Interrupt,
    Agent(AgentEvent),
    Tick,
    Redraw,
    Quit,
    // picker-related messages to be added as needed
}
```

The exact picker-related `UiMsg` variants should reflect the chosen key-routing implementation, but they should stay UI-local and must not duplicate Agent protocol concepts.

## Data Model

No persistent data model changes are required.

In-memory changes:
- add picker state to the UI `Model`;
- add built-in slash registry data;
- update `Session.settings.model` through `Command::SetModel`;
- replace the active `Session` through `Command::NewSession`.

Recognized slash commands remain UI control actions only and do not become durable Session turns.

## Execution Semantics

### Slash Parsing Rules

- Slash parsing applies only when the submitted text starts with `/` at the beginning of the Composer.
- Leading-whitespace slash text is treated as normal user text.
- Empty `/` opens the command picker rather than producing an error.
- Unknown slash commands fall through as ordinary user text and are enqueued normally.

### `/clear`

- When idle, `/clear` replaces the active `Session` with a new empty `Session` preserving current settings.
- When streaming, `/clear` interrupts and drops the active stream, then replaces the active `Session` immediately in v1 rather than waiting for the stream to finish.
- The new `Session` starts with an empty log and queue.
- `/clear` is a New Session command, not a clear-screen command.

### `/model`

- Selecting a model updates `Session.settings.model`.
- If a provider stream is already active, the current stream continues unchanged.
- The selected model affects only future provider calls.
- `/clear` preserves the selected model because it preserves `Session.settings`.

### `/theme`

- Theme changes are UI-local.
- Theme changes are allowed while streaming because they do not affect the Agent-owned Session.

### `/quit`

- `/quit` exits Miso immediately.
- `/exit` is an alias for `/quit`.
- Exit should continue to flush stable lines using the existing terminal shutdown behavior.

### Recognized Command History

- Recognized slash commands are UI control actions only.
- They do not become Session turns.
- They do not appear in the Stream as durable history.

## Testing Strategy

### Pure Unit Tests

Add tests for:
- slash parser parses `/name rest`;
- slash parser rejects empty and non-leading slash cases correctly;
- registry contains `/help`, `/clear`, `/quit`, `/model`, `/theme`;
- registry resolves `/exit` to the canonical quit command;
- registry filtering returns expected command matches;
- picker selection movement behaves consistently;
- recognized command selection opens the expected picker or action.

### UI Model Tests

Add tests for:
- typing `/` opens the command picker;
- typing `?` with empty Composer opens help;
- selecting or submitting `/help` opens help;
- `/quit` sets `quit` without enqueueing a user message;
- `/exit` behaves the same as `/quit`;
- `/clear` sends `Command::NewSession`;
- `/model` opens the model picker;
- selecting a model sends `Command::SetModel`;
- `/theme` opens the theme picker;
- selecting a theme updates live UI theme state;
- unknown slash text is enqueued as an ordinary user turn;
- recognized slash commands are not enqueued as user turns;
- model and theme pickers mark the current selection.

### Agent Loop Tests

Add tests for:
- `Command::NewSession` resets session log, queue, and id while preserving settings;
- `Command::SetModel` updates `Session.settings.model`;
- `SetModel` during streaming affects only future cycles.

## Trade-Offs

- Keeping the picker outside `tui-realm` components reduces framework complexity and keeps transient picker state out of Session Projection, but it means a little more custom draw and key-routing logic in the `Model`.
- Using explicit `Agent Command` variants for `/clear` and `/model` is more work than encoding slash text as user messages, but it preserves the Agent/UI boundary and keeps session mutation typed.
- Limiting `?` help to an empty Composer avoids hijacking ordinary typing, but makes help slightly less aggressive than a global shortcut.
- Using a static v1 model list is simpler than remote discovery, but may need revision once provider-specific model catalogs exist.

## Open Questions

- What exact built-in default model choices should ship in the v1 configured model list for each supported Provider Profile?
