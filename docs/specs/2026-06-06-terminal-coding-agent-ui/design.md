# Terminal Coding Agent — UI Architecture

## Problem

We need a terminal user interface for a coding agent that:
1. Uses the terminal's native scrollback (not an alternate screen) so conversation history survives exit and can be scrolled/copied like any command output
2. Allows the user to interrupt an in-progress agent turn mid-stream and inspect state
3. Is testable without a runtime or mocks
4. Uses standard ratatui components where possible

The tension: Elm architecture wants `view` as a pure function re-run every frame, but scrollback layout works because finalized history is written once and owned by the terminal. The resolution: viewport is the pure-Elm surface; everything above it is a side effect.

## Scope

**In scope:**
- The TUI event loop and state architecture
- The Elm core (`State`, `update`, `view`, `Msg`, `Cmd`)
- The turn state machine (Idle → Streaming → AwaitingApproval → RunningTool)
- Scrollback commit logic and viewport rendering boundary
- Key routing (turn approval → composer)
- Streaming token accumulator with newline commit boundary
- Command executor interface (async task that receives `Cmd` and sends results back as `Msg`)

**Out of scope:**
- The agent's prompting logic, tool set, or model integration
- LLM client implementation
- Specific tools the agent can run
- Session persistence/export
- Settings panel content
- Theme system beyond basic status-line theming
- Subagents (treated as opaque tool calls from the UI perspective)
- Modal overlays and slash-commands (deferred to v2)

## User Stories

**US-1: Submit a message**
- As a user, I want to type in a composer and press Enter to send a message to the agent, so that I can start a turn.
- Given the composer has text, when I press Enter, then the turn becomes in-flight and the LLM is called.
- Priority: must

**US-2: See streaming response**
- As a user, I want to see the agent's response appear token-by-token in the viewport, so that I know it's working.
- Given a turn is in-flight, when tokens arrive, then they appear in the viewport and commit to scrollback when stable.
- Priority: must

**US-3: Interrupt a turn**
- As a user, I want to press Ctrl-C to cancel an in-progress turn, so that I can stop a runaway response.
- Given a turn is Streaming, RunningTool, or AwaitingApproval, when I press Ctrl-C, then the turn becomes Idle and any pending async work is cancelled.
- Priority: must

**US-4: Approve a tool call inline**
- As a user, I want to review and approve/deny a proposed tool call rendered inline in the transcript flow, so that I control what the agent executes.
- Given the LLM proposes a tool call, when the approval prompt renders, then pressing `y` runs the tool and pressing `n` cancels it.
- Priority: must

**US-5: Copy conversation history after exit**
- As a user, I want to scroll up after the agent exits and select/copy earlier conversation text, so that I can save or share it.
- Given the agent has exited, when I scroll up in the terminal, then all finalized conversation lines are visible in scrollback.
- Priority: must

## Constraints

- **No alternate screen.** The terminal keeps its scrollback. We write to the main screen.
- **Single Tokio runtime.** All async work runs on one runtime; no crossbeam bridge thread.
- **`update` is synchronous.** No `.await` inside `update`. The moment it becomes async, three things rot: state interleaving, testability, and Cmd discipline.
- **All side effects via `Cmd`.** `update` returns commands; an executor performs them. Results loop back as new `Msg`s.
- **Standard ratatui components.** Custom widget layer kept small: composer, inline approval prompt. Scrollback insertion uses stock ratatui.
- **60Hz render heartbeat.** `tokio::time::interval(Duration::from_millis(16))` drives `view` and commit animation.
- **Agent owns conversation history.** The UI sends raw user input and receives tokens/events. It never holds the structured message history.

## Context

This is a greenfield Rust project (`miso`). The codebase currently contains only a `Hello, world!` main.rs and an empty Cargo.toml. No existing domain model, architecture, or specs.

The terminal coding agent will eventually have three conceptual layers:
1. **UI layer** (this spec) — handles input, rendering, scrollback, and the turn state machine
2. **Agent layer** (future spec) — LLM client, tool definitions, prompt construction, context management, subagent orchestration
3. **Integration layer** (future spec) — session persistence, MCP/tools browser, settings

This spec owns layer 1. It defines the interface (`Msg`/`Cmd`) through which layers 2 and 3 will integrate. The agent layer is opaque: the UI sends `Cmd`s and receives `Msg`s without knowing how the agent executes them.

## Architecture

### Component Structure

```
Effectful Edge (IO)                        Functional Core (Pure)
┌─────────────────────────────────────┐    ┌──────────────────────────────┐
│ Terminal input task                  │    │                              │
│   → reads crossterm events           │    │  update(&mut State, Msg)     │
│   → sends Msg::Submit,               │───▶│    → sync, pure              │
│      Msg::ComposerKey, etc.          │    │    → returns Vec<Cmd>        │
│                                      │    │                              │
│ Command executor (opaque)            │◀───│  view(&State)                │
│   → receives Cmd from cmd_tx         │    │    → sync, pure              │
│   → black box: LLM, tools, etc.    │    │    → draws viewport only     │
│   → sends results back as Msg        │    │                              │
│                                      │    │  State (domain model)        │
│ Scrollback insertion                 │    │    → Turn, Composer,         │
│   → terminal.insert_before(lines)   │◀───│      StreamBuf               │
│   → uses ratatui Viewport::Inline   │    │                              │
│                                      │    │                              │
│ Tick handler                         │    │                              │
│   → sends Msg::Tick to update        │───▶│                              │
│   → calls view for render heartbeat  │    │                              │
└─────────────────────────────────────┘    └──────────────────────────────┘
```

### Domain Model

#### State (the Elm Model)

```rust
pub struct State {
    pub composer: Composer,          // multi-line editable input buffer
    pub status: StatusLine,         // current mode, token count, etc.
    pub turn: Turn,                  // the agent turn state machine
    pub stream: Option<StreamBuf>,   // in-flight assistant content
}
```

#### Turn (state machine)

```rust
pub enum Turn {
    Idle,
    Streaming,                                    // LLM producing text
    AwaitingApproval { call: ToolCall, id: CallId }, // user must allow/deny
    RunningTool { call: ToolCall, id: CallId },    // tool executing async
}
```

The whole turn is one enum. "What is cancellable right now" is just "what state are we in." Ctrl-C while `RunningTool` is `Msg::Interrupt`; `update` matches the current state, returns `Cmd::KillTool`, sets `turn = Idle`. Ctrl-C while `AwaitingApproval` sets `turn = Idle` with no Cmd (the tool hasn't started yet). The payoff for keeping `update` sync: the turn is inspectable and interruptible because it's data, not a parked future.

### Multi-step agent loop

A single turn is a cycle through states, not a one-way trip:

```
Idle → Streaming (user submits)
     → ToolCallProposed → AwaitingApproval → RunningTool
     → ToolResult → Streaming (call LLM again with tool result)
     → ... repeat ...
     → TurnComplete → Idle
```

`update` advances this cycle. `Cmd::CallLlm { user_text }` starts or resumes the LLM stream. `Cmd::RunTool` runs a tool. `Msg::ToolResult` feeds back into the cycle. This is why `update` is a state machine instead of an `async fn` — the cycle is inspectable and interruptible at every transition.

### Auto-approval hook

Not every tool needs user approval. Sandboxed or read-only tools should skip `AwaitingApproval` and go straight to `RunningTool`. `update` checks an approval policy (the policy itself is out of scope, owned by the agent layer) before deciding which state to enter on `ToolCallProposed`. The hook must exist in scope even if the policy content does not.

#### StreamBuf (streaming accumulator)

```rust
pub struct StreamBuf {
    pub raw: String,              // every TokenDelta appends here
    pub committed_len: usize,   // bytes already flushed to scrollback
}
// tail is derived in view: raw[committed_len..].split('\n').last()
```

On each `Msg::TokenDelta`:
1. Append token to `raw`
2. `committed_len` does not change — `TokenDelta` only accumulates

On each `Msg::Tick`:
1. Find last newline in `raw[committed_len..]`
2. Everything before that newline → `Cmd::InsertHistory(lines)` → updates `committed_len`
3. Everything after → stays live, derived as the tail in `view`

On `Msg::TurnComplete` or `Msg::Interrupt`:
1. Drain remaining `raw[committed_len..]` as final `Cmd::InsertHistory`
2. Clear `stream`

Holdback rule (deferred, see Open Questions): even newline-terminated lines inside a structure that reflows (open code fence, incomplete table) stay in `tail` until the structure closes.

#### Composer

Multi-line editable text area. Evaluate `tui-textarea` crate before writing a custom implementation. Owns cursor position, selection, and key-handling logic.

### Key Routing (one precedence chain)

1. **Turn state** — if `turn` is `AwaitingApproval`, keys go there (`y`/`n`).
2. **Composer** — everything else edits the input buffer.

### Correlation IDs

Every async `Cmd` that can have multiple in-flight carries an id:
- `Cmd::RunTool(ToolCall, CallId)` → `Msg::ToolResult(CallId, Output)`
- `Cmd::KillTool(CallId)` → no result (fire and forget)

`update` checks that the returned `CallId` still matches `turn` before acting. A result from a tool already cancelled gets dropped.

## API Design

### Msg Catalog (everything that flows into the loop)

```rust
pub enum Msg {
    // Input
    Submit(String),
    ComposerKey(KeyEvent),
    Paste(String),
    Interrupt,
    Resize(u16, u16),

    // Agent
    TokenDelta(String),
    ToolCallProposed(ToolCall, CallId),
    ToolResult(CallId, ToolOutput),
    TurnComplete,
    LlmError(String),

    // Approval
    ApprovalAnswered(CallId, Decision),

    // Lifecycle
    Tick,
    Quit,
}
```

### Cmd Catalog (everything that flows out)

```rust
pub enum Cmd {
    CallLlm { user_text: String },  // agent layer owns history; UI sends what user typed
    RunTool(ToolCall, CallId),
    KillTool(CallId),
    InsertHistory(Vec<Line<'static>>),
    Quit,
}
```

### Error Handling

- `LlmError(String)` is a `Msg`, not an exception. `update` receives it, transitions `turn` to `Idle`, and displays the error in the status line.
- Tool execution failures are `ToolOutput::Error(String)`, not panics. `update` includes them in the next `CallLlm` context.
- No `Result` in `update` — it always succeeds synchronously. Failures are state transitions.

## Data Model

### State Shape (detailed)

```rust
pub struct State {
    pub composer: Composer,
    pub status: StatusLine,
    pub turn: Turn,
    pub stream: Option<StreamBuf>,
}

pub struct Composer {
    pub buffer: String,
    pub cursor: (usize, usize), // (line, column)
    // ... tui-textarea integration or custom impl
}

pub struct StatusLine {
    pub mode: StatusMode,
    pub message: Option<String>,
}

pub enum StatusMode {
    Idle,
    InFlight,
    Error,
}

pub enum Turn {
    Idle,
    Streaming,
    AwaitingApproval { call: ToolCall, id: CallId },
    RunningTool { call: ToolCall, id: CallId },
}

pub struct StreamBuf {
    pub raw: String,
    pub committed_len: usize,
}
```

### Commit Bookkeeping

- `StreamBuf.committed_len` tracks how much of `raw` has been flushed to scrollback.
- On resize, `view` full-reflows the in-flight stream from `raw` (from `committed_len` onward). Already-committed lines are the terminal's now and must not be re-emitted.
- The UI has no conversation history. The agent layer owns it. Scrollback is the only persistent record.

## Trade-offs

### Why Elm over direct async state

**Alternative:** Wrap `State` in `Arc<RwLock<State>>`, let async tasks mutate directly, call `update` only for input.

**Why we rejected it:** The moment async tasks hold the lock, state changes across await points and the single source of truth gains interleaving you can't reason about. Testing requires an async runtime and mock streams. A cancelled tool might still mutate state after you thought you killed it. The turn is no longer inspectable — it's a stack of futures.

**Cost:** Agent loop (LLM proposes tool → you run it → feed result back) can't be a tidy `async fn` with `.await` in a loop. It's a state machine in `State`, advanced by messages. More verbose, but the point — it makes the turn interruptible.

### Why ratatui over raw crossterm

**Alternative:** Use `crossterm` directly for all rendering. Hand-roll layout, wrapping, borders, and widgets.

**Why we rejected it:** The composer alone (multi-line editable area with cursor movement, selection, and scroll) is significant work. Lists, paragraphs, status lines, and modals all have standard ratatui implementations. The custom widget layer is expected to be small: composer (evaluate `tui-textarea` first), and inline approval prompt.

**Cost:** ratatui is an additional dependency and we must work within its `Frame`/`Widget` model.

### Why all-Tokio over crossbeam bridge

**Alternative:** crossbeam channel for events (non-blocking unbounded send safe from async tasks) + tokio mpsc for commands, or all-crossbeam with a dedicated dispatcher thread.

**Why we rejected it:** All-Tokio wins on uniformity: one channel type, one async model, no bridge thread. The risk — that an async `select` could tempt us to make `update` async — is handled by the architectural rule: `update` stays sync regardless of the loop being async.

**Why it works:** Tokio's unbounded channel sender (`UnboundedSender::send`) is synchronous and non-blocking — it returns `Result` immediately with no `.await`. This is precisely why all-Tokio works for our architecture: the sync `update` returns `Vec<Cmd>` and the main loop dispatches them synchronously. The bounded sender would require `.await` and is the wrong choice for cross-boundary dispatch from sync code.

## Implementation Notes

### Ctrl+C Behavior (Double-Press in Idle)

Implemented time-based double-press Ctrl+C in Idle state:
- **Idle + text** → Ctrl+C clears the composer (no-op command)
- **Idle + empty** → First Ctrl+C sets `last_interrupt` timestamp; second Ctrl+C within 500ms → `Cmd::Quit`
- **Any active turn** → Ctrl+C interrupts the turn (unchanged behavior)
- **Reset on any keypress** → `ComposerKey`, `Paste`, or `Submit` resets `last_interrupt` to prevent accidental quit after typing

The 500ms window is a standard REPL pattern (IPython, Node.js). `last_interrupt` is an `Option<Instant>` on `State`, making it inspectable and testable.

### Open Questions (deferred, not structural)

These don't change the architecture; resolve them during build.

1. **Resize without double-committing.** On resize we full-reflow the in-flight stream from source, but already-committed scrollback lines are the terminal's now and must not be re-emitted. Confirm the bookkeeping (`committed_len`) survives a resize cleanly.

2. **Holdback coverage.** Even a newline-terminated line gets held in the viewport if it's inside a structure a later line can override. Tables and code fences for sure; audit the rest of the markdown block types for anything else that reflows. Start with the plain newline rule; add holdback only for structures that actually reflow.

3. **Composer implementation.** Evaluate `tui-textarea` crate. If it integrates cleanly, use it. If not, a custom Composer is acceptable but document why.

4. **Scrollback terminal compatibility.** Enable the `scrolling-regions` feature on ratatui. Test on target terminals early; if a terminal doesn't support scroll regions, ratatui falls back to clear-and-redraw (flicker, but correct). The fallback is acceptable for v1 but should be noted.

---

## Implementation Plan

### Phase 1: Domain Model (Types)

**T1: Set up project dependencies**
- **Inputs:** design.md constraints (ratatui, tokio, crossterm)
- **Description:** Update Cargo.toml with ratatui (with scrolling-regions feature), tokio (full), crossterm, and optionally tui-textarea. Create the module structure (lib.rs, state.rs, msg.rs, cmd.rs).
- **Files:** `Cargo.toml` (modify), `src/lib.rs` (create), `src/state.rs` (create), `src/msg.rs` (create), `src/cmd.rs` (create)
- **Validation:** `cargo check` passes with no errors.

**T2: Define domain types**
- **Inputs:** Data Model section, Turn enum, StreamBuf struct
- **Description:** Define `CallId`, `Decision`, `ToolCall`, `ToolOutput` as opaque newtypes or minimal structs. Define `Turn`, `StreamBuf`, `Composer`, `StatusLine`, `StatusMode`. Keep them simple — no logic yet, just data shapes. `StreamBuf` has `raw` and `committed_len` only — the tail is derived in `view`.
- **Files:** `src/state.rs` (modify)
- **Validation:** All types compile. `Turn` is an enum with all four variants. `StreamBuf` has `raw` and `committed_len` fields.

**T3: Define Msg and Cmd enums**
- **Inputs:** API Design section
- **Description:** Define `Msg` with all variants from the catalog. Define `Cmd` with all variants. These are pure data — no behavior. `Cmd::CallLlm` carries `user_text: String`.
- **Files:** `src/msg.rs` (modify), `src/cmd.rs` (modify)
- **Validation:** All Msg and Cmd variants exist and compile. `Msg::ApprovalAnswered` carries `CallId` and `Decision`. `Cmd::CallLlm` carries `user_text`.

**T4: Define State and its constructor**
- **Inputs:** State struct from Data Model
- **Description:** Assemble the `State` struct with all fields. Implement `Default` or a `new()` constructor. `turn` starts `Idle`, `stream` starts `None`.
- **Files:** `src/state.rs` (modify)
- **Validation:** `State::default()` compiles and creates a sensible initial state.

### Phase 2: Functional Core (update)

**T5: Implement update for input messages**
- **Inputs:** Key routing rules, State shape
- **Description:** Implement `update(&mut State, Msg) -> Vec<Cmd>` for `Submit`, `ComposerKey`, `Paste`, `Interrupt`, `Resize`. For `Submit`, transition `turn` to `Streaming` and return `Cmd::CallLlm { user_text }`. For `Interrupt`, match on `turn` state — `Streaming` or `AwaitingApproval` → set `turn = Idle` (and `KillTool` if `RunningTool`); `Idle` → no-op. Composer editing is deferred to T10.
- **Files:** `src/update.rs` (create)
- **Validation:** Unit tests: `Submit` while `Idle` returns `CallLlm` and sets `turn = Streaming`. `Interrupt` while `Streaming` returns `KillTool` and sets `turn = Idle`. `Interrupt` while `Idle` returns empty vec and keeps `turn = Idle`.

**T6: Implement update for TokenDelta accumulation**
- **Inputs:** StreamBuf rules
- **Description:** On `TokenDelta`, append to `stream.raw`. `committed_len` does not change — TokenDelta only accumulates. If `stream` is `None`, create it first.
- **Files:** `src/update.rs` (modify)
- **Validation:** Unit tests: token without newline leaves `committed_len = 0` and appends to `raw`.

**T7: Implement update for TurnComplete and stream finalization**
- **Inputs:** StreamBuf drain logic
- **Description:** On `TurnComplete`, drain remaining `raw[committed_len..]` as `Cmd::InsertHistory`, clear `stream`, set `turn = Idle`. Same for `LlmError` but also set status to error mode.
- **Files:** `src/update.rs` (modify)
- **Validation:** Unit tests: `TurnComplete` with pending raw returns `InsertHistory` with the remaining text and clears `stream`. `LlmError` sets `status.mode = Error`.

**T8: Implement update for tool lifecycle**
- **Inputs:** Turn state machine, correlation ids
- **Description:** On `ToolCallProposed`, check approval policy — if auto-approved, transition to `RunningTool` and return `Cmd::RunTool`; otherwise set `turn = AwaitingApproval { call, id }`. On `ApprovalAnswered`, if id matches, transition to `RunningTool` and return `Cmd::RunTool`. On `ToolResult`, if id matches current turn, transition back to `Streaming` and return `Cmd::CallLlm { user_text: "" }`. If id doesn't match, drop the result.
- **Files:** `src/update.rs` (modify)
- **Validation:** Unit tests: mismatched `ToolResult` is dropped. Mismatched `ApprovalAnswered` is ignored. Correct `ApprovalAnswered(Allow)` transitions to `RunningTool` and emits `RunTool`.

**T9: Implement update for Tick (paced commit)**
- **Inputs:** Paced commit rule
- **Description:** On `Msg::Tick`, find last newline in `raw[committed_len..]`. Everything before that newline → `Cmd::InsertHistory(lines)` and updates `committed_len`. Everything after stays live. If no newline found, return empty vec. This creates the 60Hz paced commit animation.
- **Files:** `src/update.rs` (modify)
- **Validation:** Unit tests: Tick with a newline in raw returns InsertHistory and updates committed_len. Tick without newline returns empty vec.

**T10: Implement composer key handling**
- **Inputs:** Composer field, key routing
- **Description:** Evaluate `tui-textarea`. If using it, wrap its state in `Composer` and translate `ComposerKey` events to its API. If custom, implement basic text editing: insert chars, backspace, delete, arrows, newlines. For v1, keep it simple — single-line or basic multi-line.
- **Files:** `src/composer.rs` (create) or inline in `src/state.rs`
- **Validation:** Unit tests: typing appends to buffer. Backspace removes last char. Enter adds newline (if multi-line).

### Phase 3: View (Rendering)

**T11: Implement basic view layout**
- **Inputs:** Viewport structure, ratatui widgets
- **Description:** `view(&State, Frame)` divides the viewport into regions: status line at bottom, composer above it, remaining area for in-flight content. Use `ratatui::layout::Layout` with `Direction::Vertical`. Render composer as a `Paragraph` or `tui-textarea::TextArea`. Render status line as a `Paragraph` with style based on `StatusMode`.
- **Files:** `src/view.rs` (create)
- **Validation:** Manual test: running the app shows composer at bottom and status line above it.

**T12: Implement stream rendering**
- **Inputs:** StreamBuf tail, viewport layout
- **Description:** Derive the tail from `stream.raw[stream.committed_len..]` and render it in the main content area. For v1, plain text is fine. Position it above the status line. On resize, reflow from `raw[committed_len..]` at the new width.
- **Files:** `src/view.rs` (modify)
- **Validation:** Manual test: feeding `TokenDelta` messages shows text appearing in the viewport.

**T13: Implement inline approval prompt**
- **Inputs:** `Turn::AwaitingApproval`, view layout
- **Description:** When `turn` is `AwaitingApproval`, render a prompt in the content area showing the tool call and "y/n" question. Use standard ratatui widgets (Paragraph, Block). The prompt replaces the stream area while approval is pending.
- **Files:** `src/view.rs` (modify)
- **Validation:** Manual test: `ToolCallProposed` message causes the prompt to render.

### Phase 4: Effectful Edge (Async Shell)

**T14: Set up terminal with ratatui inline viewport**
- **Inputs:** Constraints (no alternate screen), ratatui Viewport::Inline
- **Description:** Initialize terminal with `Viewport::Inline` (with appropriate height). Enable `scrolling-regions` feature. Enter raw mode. Set up panic hook to restore terminal. The terminal should draw at the bottom of the screen, leaving scrollback above untouched.
- **Files:** `src/app.rs` (create)
- **Validation:** Manual test: running `cargo run` shows the viewport at the bottom. Exiting restores the terminal. Scrollback above is intact.

**T15: Implement input reading task**
- **Inputs:** crossterm event reading, Msg catalog
- **Description:** Spawn a tokio task that reads `crossterm::event::read()` and translates key events to `Msg::ComposerKey`, `Msg::Submit`, `Msg::Interrupt`, etc. Sends them to the main loop via `tokio::mpsc::unbounded_channel`. Handle `Ctrl-C` as `Msg::Interrupt`, `Enter` as `Msg::Submit` when composer is focused.
- **Files:** `src/input.rs` (create)
- **Validation:** Manual test: typing sends characters to composer. Enter submits. Ctrl-C interrupts.

**T16: Implement command executor stub**
- **Inputs:** Cmd catalog, opaque agent dispatch
- **Description:** Create an async task that receives `Cmd` from a channel and produces `Msg`. For v1, it's a stub: `CallLlm` returns a few `TokenDelta` messages followed by `TurnComplete`. `RunTool` returns `ToolResult` after a delay. `InsertHistory` calls `terminal.insert_before(lines)`. `KillTool` is a no-op. `Quit` signals loop exit.
- **Files:** `src/executor.rs` (create)
- **Validation:** Manual test: submitting a message triggers streaming tokens. The tokens appear in the viewport.

**T17: Implement the main event loop**
- **Inputs:** Event loop pseudocode from design.md
- **Description:** `tokio::select!` between `msg_rx.recv()` and `tick.tick()`. On message: call `update(&mut state, msg)`, dispatch returned `Cmd`s to `cmd_tx`. On tick: send `Msg::Tick` to the same handler — `update` drains one stable line (if any) and returns `Cmd::InsertHistory(lines)`, then the loop dispatches and draws. Handle `Cmd::Quit` by breaking the loop. The tick does not mutate State outside `update`.
- **Files:** `src/app.rs` (modify)
- **Validation:** Manual test: the app runs continuously, renders at ~60Hz, responds to input, and exits cleanly on Quit.

**T18: Implement scrollback insertion with ratatui**
- **Inputs:** `Cmd::InsertHistory`, `Viewport::Inline`, ratatui `insert_before`
- **Description:** In the executor or a dedicated routine, handle `Cmd::InsertHistory` by calling `terminal.insert_before(lines, |buf| { /* render lines into buffer */ })`. Update `State` tracking if needed. Ensure this doesn't fight with the next `draw()`.
- **Files:** `src/executor.rs` (modify) or `src/app.rs` (modify)
- **Validation:** Manual test: after tokens commit to scrollback, scrolling up in the terminal shows the committed lines. The viewport stays at the bottom.

### Phase 5: Integration & Testing

**T19: Wire main entry point**
- **Inputs:** All previous tasks
- **Description:** `main.rs` initializes the tokio runtime, sets up channels, creates initial `State`, spawns input and executor tasks, and runs the main loop. Clean shutdown on exit.
- **Files:** `src/main.rs` (modify)
- **Validation:** `cargo run` starts the app. Typing works. Submitting works. Streaming shows tokens. Ctrl-C interrupts. Exit restores terminal.

**T20: Add unit tests for update**
- **Inputs:** update.rs, testable with no runtime
- **Description:** Write tests covering: Submit transitions, Interrupt in each state, TokenDelta accumulation, Tick commit logic, TurnComplete drain, ToolCallProposed/ApprovalAnswered/ToolResult flow, composer edits. These tests require no tokio runtime, no mocks, no async.
- **Files:** `src/update.rs` (add `#[cfg(test)]` module)
- **Validation:** `cargo test` passes all update tests.

**T21: Manual integration test**
- **Inputs:** Full app
- **Description:** Run the app. Verify: viewport at bottom, scrollback above intact, composer editable, Enter submits, tokens stream, lines commit to scrollback after newlines, Ctrl-C interrupts, approval prompt renders inline, exit clean.
- **Files:** None (manual)
- **Validation:** All user stories US-1 through US-5 are satisfied at a basic level.

---

## Plan Notes

- **Task ordering follows dependency chain:** Types → update logic → view logic → async shell → integration.
- **Each task is 15-60 minutes** of focused work.
- **Deferred to later:** Modal overlays, slash-commands, markdown rendering, holdback logic for reflowing structures, tui-textarea evaluation (decide in T10).
- **The opaque agent stub** (T16) will be replaced by real agent integration in a future spec.
- **Open questions resolved during build:** Composer implementation (T10), resize double-committing (test in T21).
