# Implementation Plan: tui-realm Migration

## Goal

Replace Miso's custom TEA-style UI architecture with tui-realm as the UI framework, while preserving native terminal scrollback, no alternate screen, the existing provider-backed agent loop, composer input, snapshot streaming, and interrupt behavior.

This is a draft for review. Do not implement from it until approved.

## Phase 1: Blocker Validation Foundation

### T1: Add tui-realm dependencies and resolve ratatui upgrade fallout

**Inputs:**
- `design.md` dependency findings: tui-realm 4.x uses ratatui 0.30 and crossterm 0.29.
- Current `Cargo.toml` uses ratatui 0.29 with `scrolling-regions`.
- Current code imports ratatui types across `src/ui/*`, `src/msg.rs`, and `src/cmd.rs`.

**Description:**
Add `tuirealm`, `tui-realm-stdlib`, and `tui-realm-textarea` dependencies. Upgrade ratatui/crossterm-compatible usage as needed so the current codebase still compiles before the migration cutover. Keep the old UI shell intact in this task; this task only establishes dependency compatibility.

**Files:**
- Modify: `Cargo.toml`
- Modify: `Cargo.lock`
- Modify: existing Rust files only where required by ratatui/crossterm API changes

**Validation:**
- `cargo check` passes.
- No old UI files are deleted in this task.
- `ratatui` resolves to the version required by tui-realm.

### T2: Define migrated UI model boundary types

**Inputs:**
- `design.md` sections: UI Messages, User Events, Agent Boundary, Data Model.
- Existing protocol types in `src/agent/protocol.rs` and `src/agent/types.rs`.

**Description:**
Create the type surface for the tui-realm app: component IDs, UI messages, turn summary, and render projection state. Reuse `crate::agent::protocol::{AgentEvent, Command}` and `crate::agent::types::{Session, UserMessage, EntryStatus}` instead of defining duplicate agent protocol types. Keep these types independent from the old `Msg`/`Cmd` reducer architecture so future tasks can migrate toward them cleanly.

**Files:**
- Create: `src/ui/realm/mod.rs`
- Create: `src/ui/realm/types.rs`
- Modify: `src/ui/mod.rs`
- Modify: shared exports if needed in `src/lib.rs`

**Validation:**
- `cargo check` passes.
- New types do not depend on `src/msg.rs`, `src/cmd.rs`, or `src/ui/update.rs`.
- New UI model types reuse the existing `AgentEvent::SessionSnapshot` and `AgentEvent::Error` protocol.
- New UI model command dispatch can target existing `Command::Enqueue(UserMessage)` and `Command::Cancel`.
- No duplicate `AgentCommand`, token-delta event, or tool-approval protocol is introduced.

### T3: Build a tui-realm terminal bridge for inline scrollback

**Inputs:**
- `design.md` Scrollback Boundary and Terminal Bridge sections.
- Current scrollback implementation in `src/ui/app.rs` using `TerminalOptions { viewport: Viewport::Inline(8) }` and `terminal.insert_before(...)`.
- tui-realm `CrosstermTerminalAdapter::new_with_options` and `TerminalAdapter::raw_mut()`.

**Description:**
Create a project-local terminal bridge around tui-realm's crossterm terminal adapter. It must initialize an inline viewport without entering alternate screen, draw tui-realm frames, insert finalized history before the viewport, and restore raw mode/terminal state. This bridge is the only acceptable project-local adapter because native scrollback is a hard product constraint.

**Files:**
- Create: `src/ui/realm/terminal.rs`
- Modify: `src/ui/realm/mod.rs`

**Validation:**
- `cargo check` passes.
- Terminal bridge construction uses `Viewport::Inline`.
- There is no alternate-screen entry in the bridge.
- `insert_history` uses the raw ratatui terminal path or equivalent and is callable independently of old `App`.

### T4: Create a minimal tui-realm validation model

**Inputs:**
- `design.md` Chosen Approach and Target Component Structure.
- New boundary types from T2.
- Terminal bridge from T3.

**Description:**
Create a minimal tui-realm model that mounts enough components to validate the framework shell: a composer placeholder, a stream/status placeholder, and event handling for tick/redraw/quit. This model is a validation target, not the final UI. Keep old runtime wiring intact until the model proves compile-time viability.

**Files:**
- Create: `src/ui/realm/model.rs`
- Create: `src/ui/realm/components/mod.rs`
- Create: `src/ui/realm/components/status.rs`
- Create: `src/ui/realm/components/stream.rs`
- Modify: `src/ui/realm/mod.rs`

**Validation:**
- `cargo check` passes.
- The model owns `Application<Id, UiMsg, AgentEvent>`.
- The model can mount and render at least one tui-realm component.
- The old custom `App` still exists and has not been deleted.

## Phase 2: Agent Event and Command Integration

### T5: Preserve the existing agent task boundary

**Inputs:**
- `design.md` Agent Boundary section.
- Existing `src/agent/protocol.rs`, `src/agent/loop_task.rs`, and `src/agent/types.rs`.
- New tui-realm model boundary types from T2.

**Description:**
Keep the provider-backed `agent_task` and current protocol as the migration boundary. Add any small UI-side adapter/type plumbing needed for the tui-realm model to hold an `UnboundedSender<Command>` and receive `AgentEvent` values, but do not modify the agent loop into a stub executor and do not add parallel command/event enums.

**Files:**
- Modify: `src/ui/realm/model.rs`
- Modify: `src/ui/realm/types.rs`
- Modify: `src/main.rs` channel type usage when the new shell is wired in a later task

**Validation:**
- `cargo check` passes.
- Existing agent task signatures remain centered on `mpsc::UnboundedReceiver<Command>` and `mpsc::Sender<AgentEvent>`.
- The UI model imports and uses `crate::agent::protocol::Command` rather than a new `AgentCommand` type.
- Tool approval remains explicitly future/protocol-v2 work.

### T6: Add an agent event source for tui-realm user events

**Inputs:**
- tui-realm event source/port capabilities from the design research.
- Agent event channel emitted by the existing `agent_task`.
- `design.md` User Events section.

**Description:**
Bridge agent events into the tui-realm model as `AgentEvent` user events or the approved app-shell bridge equivalent. Prefer tui-realm async ports if they fit the channel shape. If async ports are too awkward, keep the bridge inside the tui-realm model loop while preserving tui-realm as the UI owner.

**Files:**
- Create: `src/ui/realm/agent_events.rs`
- Modify: `src/ui/realm/model.rs`
- Modify: `src/ui/realm/mod.rs`

**Validation:**
- `cargo check` passes.
- An `AgentEvent::SessionSnapshot(Session)` can reach model handling without using old `Msg`.
- No component owns the executor or performs LLM/tool IO directly.
- The chosen event-source strategy is documented in comments or the spec Implementation Notes if it differs from async ports.

### T7: Dispatch user-triggered work through the agent command sink

**Inputs:**
- Existing `Command` type from `src/agent/protocol.rs`.
- Existing agent task boundary from T5.
- Model from T4.

**Description:**
Wire the tui-realm model so app-level messages can send agent commands through a command sink. This covers submitted composer text and interrupt using the existing protocol. Tool approval/denial is intentionally not implemented until the agent protocol grows approval support.

**Files:**
- Modify: `src/ui/realm/model.rs`

**Validation:**
- `cargo check` passes.
- Submitting text sends `Command::Enqueue(UserMessage::new(text))`.
- Interrupt sends `Command::Cancel` when work is active.
- No approval/run-tool command is invented by the UI migration.

## Phase 3: tui-realm Components

### T8: Implement composer with tui-realm-textarea

**Inputs:**
- `design.md` Composer section.
- `tui-realm-textarea` component API.
- Existing theme roles in `src/ui/theme.rs`.

**Description:**
Create the composer as a tui-realm app component backed by `tui-realm-textarea`. It must support multi-line text entry, submit current contents, clear after submission, and basic editing. Exact current Emacs-style keybindings, kill ring behavior, and custom cursor rendering are not required.

**Files:**
- Create: `src/ui/realm/components/composer.rs`
- Modify: `src/ui/realm/components/mod.rs`
- Modify: `src/ui/realm/model.rs`

**Validation:**
- `cargo check` passes.
- Composer mounts as `Id::Composer` and is active by default.
- Typing changes composer state.
- Submit emits `UiMsg::SubmitComposer` or equivalent with current text.
- Submit clears composer contents.

### T9: Implement live stream view and scrollback commit path

**Inputs:**
- `design.md` Stream View and Scrollback Boundary sections.
- Terminal bridge from T3.
- Agent event source from T6.

**Description:**
Implement live stream rendering for uncommitted agent output and commit finalized lines to native scrollback. The UI should retain only the live tail after commit and should not store a full transcript. The commit rule can start with newline-based stable lines, matching the existing behavior.

**Files:**
- Modify: `src/ui/realm/components/stream.rs`
- Modify: `src/ui/realm/model.rs`
- Modify: `src/ui/realm/terminal.rs` if commit formatting needs bridge support

**Validation:**
- `cargo check` passes.
- `AgentEvent::SessionSnapshot` updates the live stream projection from the in-flight assistant entry.
- Finalized assistant entries are inserted through terminal bridge history insertion.
- After commit, the live stream projection excludes committed finalized entries.
- UI state does not accumulate full transcript history.

### T10: Reserve future tool approval seam

**Inputs:**
- `design.md` Approval Prompt and Component IDs sections.
- Current protocol-v2 stubs in `src/agent/protocol.rs`, `src/agent/types.rs`, and `src/provider/types.rs`.
- Model/component boundaries from T2-T7.

**Description:**
Reserve the model/component seam for future tool approval without adding fake protocol support. If an `Id::Approval` placeholder is useful, keep it inert and documented. Do not create `ToolCallProposed`, run-tool, or deny-tool UI protocol in this migration.

**Files:**
- Modify: `src/ui/realm/components/mod.rs`
- Modify: `src/ui/realm/model.rs`

**Validation:**
- `cargo check` passes.
- No production path references nonexistent `AgentEvent::ToolCallProposed` or run-tool/deny-tool commands.
- Future approval seam is documented in code comments or spec Implementation Notes if any placeholder remains.
- Current composer/stream/status focus behavior is unaffected.

### T11: Implement status line and spinner behavior

**Inputs:**
- `design.md` Status Line section.
- Existing theme roles in `src/ui/theme.rs`.
- tui-realm tick event behavior.

**Description:**
Implement a status component that renders idle, streaming, interrupted, and error states from the current session/protocol. Spinner animation should be driven by tui-realm ticks instead of the old Tokio tick interval. Awaiting-approval and running-tool statuses are future protocol-v2 states only.

**Files:**
- Modify: `src/ui/realm/components/status.rs`
- Modify: `src/ui/realm/model.rs`
- Modify: existing theme/component internals only if needed for reuse

**Validation:**
- `cargo check` passes.
- Status changes on submit, session snapshot streaming/finalization, interrupt, and error.
- Spinner advances on tui-realm tick events.
- Status component does not depend on old `State` or `StatusLine` types.

## Phase 4: Cutover and Removal

### T12: Wire main.rs to the tui-realm model

**Inputs:**
- Terminal bridge from T3.
- Model from T4.
- Agent command/event bridge from T5-T7.
- Components from T8-T11.

**Description:**
Replace startup wiring so `main.rs` launches the tui-realm model with the existing provider-backed agent task instead of the old `ui::app::App`, custom input task, and old UI message/command channels. Preserve config loading, tracing initialization, theme initialization, provider creation, and agent task spawning.

**Files:**
- Modify: `src/main.rs`
- Modify: `src/ui/mod.rs`
- Modify: `src/lib.rs` if exports change

**Validation:**
- `cargo check` passes.
- Running the binary starts the tui-realm UI shell.
- No custom input task is spawned.
- Config, tracing, theme initialization, provider creation, and `agent_task` spawning still happen before or alongside UI rendering as appropriate.

### T13: Remove old custom UI architecture

**Inputs:**
- Successful tui-realm shell cutover from T12.
- `design.md` No long-term dual path constraint.

**Description:**
Delete or retire old UI-framework files and old UI message/command primitives that are no longer part of the architecture. Keep only reusable theme/presentational code that is still used by tui-realm components.

**Files:**
- Delete or empty through module removal: `src/ui/app.rs`
- Delete or empty through module removal: `src/ui/input.rs`
- Delete or empty through module removal: `src/ui/update.rs`
- Delete or empty through module removal: `src/ui/state.rs` if all shared types moved
- Delete or retire: `src/msg.rs`
- Delete or retire: `src/cmd.rs`
- Modify: `src/ui/mod.rs`
- Modify: `src/lib.rs`

**Validation:**
- `cargo check` passes.
- No production module imports old `Msg`, old `Cmd`, old `State`, or old `update`.
- No long-term parallel UI shell remains.
- Reusable theme/components remain only if referenced by new tui-realm components.

### T14: Replace tests with behavior-focused tui-realm/model tests

**Inputs:**
- New model/component seams from T4-T11.
- Existing old reducer tests as behavior references only.
- `design.md` acceptance criteria.

**Description:**
Remove tests that assert old internal reducer architecture and add behavior-focused tests around the new seams. Test the model and components through tui-realm-compatible interfaces where possible: submit flow, session snapshot handling, interrupt behavior, scrollback commit bookkeeping, and status changes.

**Files:**
- Modify: test modules in migrated files
- Create: `src/ui/realm/tests.rs` or colocated component/model test modules
- Modify or delete old tests inside removed modules

**Validation:**
- `cargo test` passes.
- Tests cover composer submit, session snapshot stream projection, scrollback commit bookkeeping, interrupt, and status transitions.
- Tests do not require the old reducer architecture.

### T15: Manual terminal validation and spec sync

**Inputs:**
- Completed cutover and tests from T12-T14.
- `design.md` acceptance criteria.

**Description:**
Run the migrated app manually to validate terminal behavior that is hard to prove in unit tests. Update the design spec's Implementation Notes with any final decisions from implementation, especially terminal bridge strategy and agent event-source strategy.

**Files:**
- Modify: `docs/specs/2026-06-10-tui-realm-migration/design.md`

**Validation:**
- `cargo run` starts without entering alternate screen.
- Submitted text reaches the existing agent loop and renders provider-backed session snapshots when provider configuration is available.
- Finalized output remains in native terminal scrollback after exit.
- Future approval seam remains documented without fake runtime protocol.
- `cargo check` and `cargo test` pass after documentation sync.

## Dependency Map

```text
T1
  -> T2
    -> T3
      -> T4
        -> T5
          -> T6
            -> T7
              -> T8
              -> T9
              -> T10
              -> T11
                -> T12
                  -> T13
                    -> T14
                      -> T15
```

T8-T11 can be implemented in parallel after T7 if the model/component interfaces are stable.

## Review Notes

- The plan intentionally validates tui-realm/scrollback before deleting the old shell.
- The plan intentionally does not preserve current composer internals.
- The plan intentionally avoids creating a long-term compatibility layer between old TEA and tui-realm.
