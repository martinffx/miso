# tui-realm Migration

## Problem

Miso currently has a custom Elm-style TUI architecture built directly on ratatui: custom message routing, custom app shell, custom input task, custom reducer, custom composer, and custom rendering boundaries. That was useful for proving the terminal coding-agent interaction, but the project is early and should not grow a homegrown UI framework.

We want to migrate to `tui-realm` as the UI framework while preserving the product constraints that make Miso distinct: no alternate screen, native terminal scrollback, the existing async agent boundary, and an interactive composer flow.

## Scope

**In scope:**
- Replace the custom UI shell with `tuirealm::Application` and tui-realm component routing.
- Replace the custom input task with tui-realm event listening.
- Replace the custom composer with `tui-realm-textarea` unless a hard blocker appears.
- Model existing agent output snapshots as tui-realm user events or an approved bridge.
- Keep a small agent command sink for user-triggered agent work.
- Preserve native scrollback through tui-realm-compatible terminal access.
- Remove the old custom TEA architecture after blocker validation passes.
- Upgrade ratatui/crossterm dependencies as required by tui-realm.

**Out of scope:**
- LLM provider implementation.
- Adding tool approval protocol support or real tool execution.
- LLM provider rewrites beyond preserving the current provider-backed agent loop.
- Session persistence or transcript export.
- Modal systems, slash commands, settings panels, and multi-pane workflows.
- Exact preservation of every current composer keybinding.
- Supporting old and new UI architectures in parallel long term.

## User Stories

**US-1: Submit an instruction**
- As a user, I want to type in the composer and submit text to the agent, so that I can start an agent turn.
- Given the composer has text, when I submit it, then an agent command is sent and the composer clears.
- Priority: must.

**US-2: See streaming output**
- As a user, I want the agent response to stream into the live viewport, so that I can see progress immediately.
- Given the agent emits session snapshots, when the UI receives them, then the live viewport updates from the latest streaming assistant entry without owning the canonical transcript.
- Priority: must.

**US-3: Preserve native scrollback**
- As a user, I want finalized conversation output to remain in terminal scrollback after exit, so that I can scroll and copy it like normal terminal output.
- Given output has been finalized, when Miso exits, then the terminal's native scrollback contains that output.
- Priority: must.

**US-4: Keep a future approval seam**
- As a developer, I want the migrated UI architecture to have a clear place for a focused approval component, so that tool approval can be added when the agent protocol supports it.
- Given the current protocol has no approval request event, when the migration completes, then no duplicate approval command/event protocol is invented in the UI layer.
- Priority: future.

**US-5: Interrupt in-flight work**
- As a user, I want to interrupt streaming or tool execution, so that I can stop runaway work.
- Given an agent turn is active, when I interrupt, then the UI sends a cancellation command and returns to an idle interaction state.
- Priority: must.

## Constraints

- **tui-realm is the target UI framework.** The migration should remove the custom UI architecture rather than preserve it as a competing framework.
- **Native scrollback is non-negotiable.** If tui-realm abstraction conflicts with scrollback insertion, scrollback wins via a terminal bridge or raw-terminal access.
- **No alternate screen.** Miso must use the main terminal screen so scrollback remains visible and copyable.
- **Agent owns transcript.** The UI owns live viewport state only; the structured conversation record belongs to the agent boundary.
- **Agent output enters as events.** Agent output should flow into tui-realm as user events or an equivalent event source.
- **Agent commands leave through a command sink.** UI components should not own LLM/tool IO directly.
- **Composer behavior may change.** Prefer `tui-realm-textarea` over maintaining custom editor behavior, unless a core interaction is blocked.
- **No long-term dual path.** A short validation milestone is acceptable; parallel old/new UI shells are not.

## Context

### Existing Miso Implementation

Current files of interest:
- `src/main.rs` loads config/theme/tracing, creates UI and agent channels, spawns the custom input task and provider-backed `agent_task`, then runs `ui::app::App`.
- `src/ui/app.rs` owns the ratatui terminal, the custom state, message receiver, command sender, render loop, and native scrollback insertion.
- `src/ui/input.rs` polls crossterm and maps keyboard/resize events into custom `Msg` values.
- `src/ui/update.rs` contains composer editing, session snapshot projection, finalized-entry scrollback commit, interrupt behavior, status updates, and tests.
- `src/ui/view.rs` renders stream output, approval UI, status line, and composer.
- `src/agent/protocol.rs` defines the current UI/agent boundary: `Command::{Enqueue, Cancel}` and `AgentEvent::{SessionSnapshot, Error}`.
- `src/agent/loop_task.rs` owns the session, calls the provider, folds provider `TextDelta` events into the in-flight assistant entry, and emits `SessionSnapshot(Session)` on every change.
- `src/agent/types.rs` defines `Session`, `Entry`, `EntryStatus`, `UserMessage`, and `CallSettings`; tool call/result content is stubbed for v2.
- `src/provider/*` contains the current provider abstraction and OpenAI implementation.

The current UI architecture works, but it duplicates framework responsibilities that tui-realm already provides: application event polling, component mounting, focus management, event forwarding, component state, and rendering orchestration. The current agent/provider architecture should be preserved and bridged, not replaced by a new stub protocol.

### tui-realm Findings

`tui-realm` is a ratatui framework inspired by Elm and React. Relevant crates:
- `tuirealm = "4"`
- `tui-realm-stdlib = "4"`
- `tui-realm-textarea = "4"`

Relevant capabilities:
- `Application<ComponentId, Msg, UserEvent>` owns event polling, subscriptions, focus, and mounted components.
- `Component` defines reusable renderable/stateful components.
- `AppComponent` maps tui-realm events into application messages.
- `EventListenerCfg` configures crossterm input, ticks, sync ports, and async ports.
- `CrosstermTerminalAdapter::new_with_options` accepts ratatui `TerminalOptions`.
- tui-realm's `inline_display.rs` example demonstrates `Viewport::Inline` without entering alternate screen.

Dependency implications:
- Current Miso uses `ratatui = 0.29`.
- tui-realm 4.1.0 uses `ratatui ^0.30`.
- tui-realm 4.1.0 uses optional `crossterm ^0.29`.
- The local Rust compiler is new enough for tui-realm 4.1.0.

## Architecture

### Chosen Approach

Use a big-bang tui-realm migration with an initial blocker-validation milestone.

The validation milestone proves the hard integration points in the real project before deleting the old shell:
- tui-realm terminal running in `Viewport::Inline`.
- no alternate screen entry.
- finalized lines inserted into native scrollback.
- existing `AgentEvent::SessionSnapshot` output represented as tui-realm user events or the chosen bridge.
- composer implemented with `tui-realm-textarea`.

After validation passes, replace the custom app shell rather than maintaining both architectures.

### Target Component Structure

```text
Effectful Edge                              tui-realm UI Framework
+----------------------------------+        +--------------------------------+
| Agent command sink                |<-------| Model update                  |
| - Command::Enqueue(UserMessage)   |        | - app-level message handling  |
| - Command::Cancel                 |        | - command sink dispatch       |
| - approval protocol: future v2    |        | - scrollback commit dispatch  |
|                                  |        +---------------+----------------+
| Agent event source                |------->| tuirealm::Application         |
| - SessionSnapshot(Session)        |        | - event listener              |
| - Error(AgentError)               |        | - focus/subscriptions         |
| - approval request: future v2     |        | - mounted components          |
|                                  |        +---------------+----------------+
|                                  |                        |
| Terminal bridge                   |<-----------------------+
| - inline viewport                 |        Components
| - insert finalized scrollback     |        - Composer
| - restore terminal state          |        - StreamView
+----------------------------------+        - StatusLine
```

### Composition Root

Startup is owned by `MisoApp(MisoUi, MisoAgent)` rather than `main.rs` hand-wiring the whole runtime:
- `MisoApp` creates the command/event channels and coordinates shutdown.
- `MisoAgent` owns provider construction, initial call settings, and async `agent_task` spawning.
- `MisoUi` owns the blocking TUI runtime boundary and runs the synchronous realm `Model` on Tokio's blocking pool.

The realm `Model::run()` remains synchronous because terminal polling and ratatui/tui-realm drawing are synchronous operations. The async boundary lives at the composition root, not inside the model.

### Model Boundary

The migrated app should have a tui-realm `Model` object rather than the current `State`/`update` reducer. The model owns:
- `Application<Id, UiMsg, AgentEvent>`.
- terminal adapter/bridge.
- agent command sink.
- latest agent session snapshot as render projection.
- commit cursor/bookkeeping for finalized output inserted into scrollback.
- status/turn summary needed to route UI messages.
- quit/redraw flags.

The model handles tui-realm messages and performs edge effects. It is not a custom TEA framework; it is the app-level model expected by tui-realm examples.

### Component IDs

Initial component IDs:

```rust
enum Id {
    Composer,
    Stream,
    Status,
}
```

The composer is the default focused component. Status and stream components render state and may subscribe to tick/user events as needed. Approval remains future protocol-v2 work, but no inert approval component is mounted in this migration.

### Agent Boundary

Agent output should reuse the current protocol and enter the tui-realm app as user events or an approved bridge:

```rust
enum AgentEvent {
    SessionSnapshot(Session),
    Error(AgentError),
}
```

User-triggered work leaves through an agent command sink:

```rust
enum Command {
    Enqueue(UserMessage),
    Cancel,
}
```

The command sink is currently backed by Tokio channels. UI components should only know that they emit app messages which the model turns into `Command::Enqueue(UserMessage)` or `Command::Cancel`.

Do not introduce parallel `AgentEvent` or `AgentCommand` types in the UI migration. Tool approval should wait for a future agent-protocol expansion instead of being simulated as UI-only protocol.

### Scrollback Boundary

Native scrollback is an effectful terminal operation owned by the terminal bridge. The agent-owned `Session` is the canonical transcript; the UI keeps only the latest snapshot as a render projection plus commit bookkeeping. Finalized assistant entries are inserted into terminal scrollback and then excluded from the live viewport projection.

The terminal bridge must expose the equivalent of:
- draw a tui-realm frame.
- insert finalized lines before the inline viewport.
- restore raw mode and terminal flags on shutdown.

If `CrosstermTerminalAdapter` does not expose enough API directly, use `TerminalAdapter::raw_mut()` or a small project-local adapter around it.

### Composer

Use `tui-realm-textarea` as the composer component.

Accepted behavior changes:
- Exact current Emacs-style keybindings do not need to be preserved.
- Current custom cursor rendering does not need to be preserved.
- Current kill-ring behavior does not need to be preserved.

Required behavior:
- user can type multi-line text.
- user can submit the current composer contents.
- user can clear or edit the composer before submission.
- composer is styled through Miso's theme roles or equivalent tui-realm attributes.

### Approval Prompt

The approval prompt is not implemented by this migration because the current agent protocol explicitly stubs approval for v2. The migrated architecture must not invent duplicate UI-owned approval protocol types or mount inert approval UI. The future approval seam should be added when the agent protocol exposes approval request and decision commands.

When protocol support is added later:
- approval owns focus.
- allow sends the protocol's approval decision command.
- deny sends the protocol's denial/no-run decision command.
- interrupt cancels the pending approval and returns focus to composer.

### Stream View

The stream view renders only live, uncommitted output projected from the latest `SessionSnapshot`. It does not own transcript history.

On `AgentEvent::SessionSnapshot(session)`:
- store or replace the latest session render projection.
- render the in-flight assistant entry when its `EntryStatus` is `Streaming`.
- mark redraw needed.

On snapshot handling:
- commit newly finalized assistant entries to native scrollback.
- advance the commit cursor.
- keep only uncommitted/render-relevant entries in the live viewport projection.

### Status Line

The status line renders current interaction state:
- idle.
- streaming.
- awaiting approval, when the future protocol exists.
- running tool, when the future protocol exists.
- error.

Spinner animation should be driven by tui-realm tick events rather than a custom Tokio interval in the old app shell.

## API Design

### UI Messages

`UiMsg` should represent app-level decisions emitted by components:

```rust
enum UiMsg {
    SubmitComposer(String),
    ComposerChanged,
    Interrupt,
    Agent(AgentEvent),
    Tick,
    Redraw,
    Quit,
}
```

Component-local commands should use tui-realm's `tuirealm::command::Cmd`. Agent side effects should use `crate::agent::protocol::Command`. Avoid reintroducing a generic Miso `Cmd` enum for UI architecture.

### User Events

Use tui-realm user events for agent output:

```rust
type App = Application<Id, UiMsg, AgentEvent>;
```

The event source can be implemented with tui-realm async ports if it fits the existing `mpsc::Receiver<AgentEvent>` channel model. The implemented bridge drains ready agent events inside the realm model loop and forwards them as `UiMsg::Agent` while keeping tui-realm as the UI owner.

### Terminal Bridge

The terminal bridge interface is intentionally small:

```rust
trait MisoTerminal {
    fn draw<F>(&mut self, render: F) -> io::Result<()>
    where
        F: FnOnce(&mut Frame<'_>);
    fn insert_history(&mut self, lines: Vec<Line<'static>>) -> io::Result<()>;
    fn restore(&mut self) -> io::Result<()>;
}
```

This is an adapter for the hard scrollback requirement, not a competing UI framework. The model is generic over this trait so tests can inject fake terminals and verify successful and failed scrollback insertion behavior without opening a real terminal.

## Data Model

### Live UI State

The UI may keep:
- current turn summary.
- latest session snapshot as a render projection.
- commit cursor/bookkeeping for finalized scrollback insertion.
- status message.
- redraw/quit flags.

The UI must not keep:
- full transcript history.
- long-term session state.
- agent prompt/tool context.

### Agent Types

Reuse the existing agent data shapes:

```rust
struct Session {
    log: Vec<Entry>,
    queue: Vec<UserMessage>,
    settings: CallSettings,
}

enum EntryStatus {
    Streaming,
    Finalized,
    Interrupted,
}
```

Tool call/result content and approval decisions are explicitly protocol-v2 work.

### Turn Summary

The migrated model can retain a turn summary for UI routing:

```rust
enum TurnSummary {
    Idle,
    Streaming,
    Error(String),
}
```

This is not the old reducer state machine; it is the minimum UI state needed for focus, status, and interrupt routing.

## Migration Plan

### Phase 1: Blocker Validation

Validate in the real project:
- Add tui-realm dependencies and ratatui/crossterm upgrades.
- Create a minimal tui-realm app using `Viewport::Inline`.
- Confirm no alternate screen is entered.
- Insert a finalized line into native scrollback through the terminal bridge.
- Receive an `AgentEvent::SessionSnapshot` through tui-realm user-event flow or the chosen bridge.
- Render a `tui-realm-textarea` composer.

Exit criteria:
- `cargo check` passes.
- A minimal run preserves terminal scrollback after exit.
- The old app shell has not been deleted yet.

### Phase 2: Replace UI Shell

Replace:
- `src/ui/app.rs` custom loop.
- `src/ui/input.rs` custom crossterm polling.
- `src/msg.rs` and `src/cmd.rs` as UI-framework primitives.
- custom tick interval in the old shell.

Introduce:
- tui-realm application/model setup.
- tui-realm event listener config.
- terminal bridge.
- agent event source.
- agent command sink.

Exit criteria:
- app starts with tui-realm shell.
- composer can submit text to the existing agent task with `Command::Enqueue(UserMessage)`.
- session snapshots render streaming assistant output in the viewport.
- finalized output commits to native scrollback.

### Phase 3: Replace Components

Replace:
- custom composer rendering/editing with `tui-realm-textarea`.
- monolithic `view.rs` rendering with mounted tui-realm components.
- approval rendering with a reserved component seam only if needed for future protocol work.
- status rendering with a status component.

Retain or adapt:
- Miso theme roles.
- existing `Panel`, `Badge`, `Button`, `Spinner` only if they remain useful as component internals.

Exit criteria:
- composer, stream, and status are mounted tui-realm components.
- approval is documented as protocol-v2 work unless protocol support is intentionally added later.
- no old monolithic `view` path remains.

### Phase 4: Remove Transitional Code

Delete or retire:
- old `State` reducer architecture.
- custom composer editing logic.
- old input task.
- obsolete tests that assert old internal architecture rather than user behavior.

Add or keep tests around:
- scrollback commit behavior.
- agent event handling.
- interrupt behavior.
- composer submit behavior.
- terminal no-alternate-screen setup if testable.

Exit criteria:
- no long-term custom TEA shell remains.
- tests validate behavior through tui-realm/model seams.
- `cargo test` passes.

## Trade-offs

### Alternative A: Keep Custom TEA And Audit Against tui-realm

Rejected. The project is early, and the preference is not to support a custom TEA framework. Auditing can inform migration risks, but it should not become the target architecture.

### Alternative B: Hybrid Component Adoption

Rejected. Using tui-realm widgets while keeping the custom app shell preserves the duplication we are trying to remove.

### Alternative C: Big-Bang Migration Without Validation

Rejected. Scrollback and inline terminal behavior are hard product constraints. A short validation milestone reduces the chance of deleting working code before proving the non-negotiable integration points.

### Chosen: Big-Bang Migration With Blocker Validation

This approach removes the custom architecture early while still proving the hard terminal and agent bridges before the cutover.

## Risks

- `insert_before` may require raw terminal access outside tui-realm's normal abstraction.
- ratatui 0.29 to 0.30 may introduce API changes.
- tui-realm async ports may not match the existing agent command/event flow exactly.
- Session snapshots may be heavier than token-only events, but they match the current agent boundary and avoid duplicate protocol types.
- `tui-realm-textarea` may require accepting or re-adding composer interactions.
- Tests will need to shift from reducer internals to model/component behavior.
- The migration may temporarily reduce test coverage while old architecture tests are replaced.

## Acceptance Criteria

- Miso runs on tui-realm as the UI framework.
- The app never enters alternate screen.
- Native terminal scrollback contains finalized output after exit.
- Agent output enters the UI as tui-realm user events or the approved bridge equivalent.
- User submissions leave the UI through an agent command sink.
- Composer is implemented with `tui-realm-textarea` unless a documented blocker prevents it.
- Tool approval remains a documented future protocol-v2 seam; this migration does not invent UI-owned approval protocol.
- The old custom TEA shell is removed after migration.
- `cargo check` and `cargo test` pass.

## Implementation Notes

- The cutover now uses `MisoApp(MisoUi, MisoAgent)` as the composition root. `main.rs` loads config, initializes tracing/theme, constructs `MisoApp`, and calls `run().await`.
- `MisoUi` constructs the realm `Model` inside `tokio::task::spawn_blocking` and then calls the synchronous `Model::run()` loop there. This keeps terminal polling/rendering off Tokio async worker threads.
- The realm model processes input with `PollStrategy::Once` so submit side effects are applied before another input event is polled.
- Composer submit clears the textarea immediately, and the model defensively ignores empty or whitespace-only submissions.
- `MisoTerminal` is an actual test seam. The realm model is generic over the terminal implementation, and tests use a fake terminal to verify scrollback commit success and failure behavior.
- Terminal cleanup intentionally uses explicit `restore()?` during normal shutdown plus `Drop` as a fallback. Drop logs restore failures because it cannot propagate them.
- The old custom TEA shell modules and old `cmd`/`msg` primitives were removed from the public module graph. Approval remains protocol-v2 work, with no inert component mounted in production.

## Open Questions

- Should the terminal bridge be a project-local adapter around `CrosstermTerminalAdapter`, or should we contribute an `insert_before`-style API upstream to tui-realm?
- Should Miso keep its current theme roles as the source of truth, or translate them into tui-realm component attributes during setup?
- When protocol-v2 tool approval is added, should denied tool calls be represented as an explicit agent command or handled entirely inside the agent loop until the next model turn?
