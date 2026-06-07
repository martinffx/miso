# Handoff: Miso UI Theme + Components

## Current Status

**Branch:** `feat/ui-theme` → `origin/feat/ui-theme`
**Commits:** `d0d5c37` (themes + components), `aac43b1` (UI polish), `aae8827` (multiline composer + emacs bindings)
**Last action:** Attempted to fix Enter/Ctrl+Enter and cursor rendering issues. User rejected all approaches.

## What Was Implemented

### Completed (working)
1. **Theme system** (`src/ui/theme.rs`) — Global `OnceLock<UiTheme>`, default + catppuccin presets
2. **Config loader** (`src/config.rs`) — TOML at `~/.config/miso/config.toml`
3. **4 UI components** (`src/ui/components/`) — Panel, Badge, Button, Spinner
4. **Themed view.rs** — Uses themed components, no hardcoded colors
5. **Tick counter** (`state.tick_count`) — Drives spinner animation
6. **Composer rewrite** (`src/ui/update.rs`) — Full emacs keybindings, multiline support, word navigation, kill/yank

### Partially working / broken
- **Cursor rendering** (`src/ui/view.rs`) — Block cursor with `.reversed()` style or accent background. Flashes at ~1Hz. User reports cursor "disappears" after pressing Enter.
- **Enter/Ctrl+Enter** — `Enter` sends `ComposerNewline` (inserts `\n`), `Ctrl+Enter` sends `Submit`. User reports neither works.
- **Composer area** — Fixed at `Constraint::Length(3)` in `view.rs`. Panel borders consume 2 rows, leaving only 1 visible row of text.

## User Constraints

- **Do NOT suggest alternate key bindings** (Ctrl+G, Ctrl+J, etc. rejected)
- **Do NOT claim it's display lag** (user says it's not lag, it's "not there at all")
- **Enter and Ctrl+Enter must work** as submit vs newline
- **Composer should grow** with content

## Active Issues

### Issue 1: Enter "does nothing"
- `input.rs` sends `ComposerNewline` on Enter
- `update.rs` handles it with `insert_at_cursor("\n")`
- Buffer gets `\n`, cursor moves to line 1
- But composer area is only 3 rows with 2 borders = 1 visible row
- Line 1 is outside visible area, so user sees no change
- User says it's NOT clipping/lag — something else is wrong

### Issue 2: Ctrl+Enter not submitting
- `input.rs` checks `key.modifiers.contains(CONTROL)` on Enter
- Subagent confirmed: most terminals send same byte for Enter and Ctrl+Enter
- But user insists this is NOT the issue
- Need to investigate actual runtime behavior

### Issue 3: Cursor disappears after Enter
- User reports cursor stops flashing after pressing Enter
- Current code: `(state.tick_count / 30) % 2 == 0` to toggle visibility
- If `tick_count` stops incrementing, cursor stops flashing
- But `tick_count` increments on every `Msg::Tick` in `update.rs`
- Unless the event loop is blocked?

## Code Architecture

**Message flow:**
```
input.rs (crossterm read)
  → Msg::ComposerKey / Msg::ComposerNewline / Msg::Submit
  → app.rs msg_rx.recv()
  → update.rs update(state, msg)
  → composer_update() for key handling
  → app.rs tick fires → terminal.draw() → view.rs renders
```

**Key files:**
- `src/ui/input.rs` — Reads crossterm events, maps to Msg
- `src/ui/app.rs` — Event loop (tokio select: msg_rx vs tick)
- `src/ui/update.rs` — State updates, composer keybindings
- `src/ui/view.rs` — Rendering, cursor styling
- `src/ui/state.rs` — State struct, Composer, StatusLine, Turn
- `src/msg.rs` — Msg enum (includes ComposerNewline)

## Specs & Plans

- **Spec:** `docs/specs/2026-06-06-miso-ui-theme/design.md`
- **Plan:** `docs/specs/2026-06-06-miso-ui-theme/plan.json`
- **All beads tasks closed** except epic `miso-ni0`

## Suggested Next Steps

1. **Run the app interactively** (`cargo run`) to observe actual runtime behavior
2. **Add debug logging** to trace message flow: what Msg is sent on Enter? What does update() do?
3. **Verify Crossterm event stream** — is Enter generating ComposerKey, ComposerNewline, or something else?
4. **Check if app event loop is blocked** — does Tick still fire after Enter?
5. **Consider `tui-textarea`** crate (user linked it) — battle-tested multiline editor with scrolling

## Suggested Skills

- `code-debug` — Use disciplined diagnosis loop to find the actual runtime bug
- `spec-brainstorm` — If redesign is needed, interview user for requirements
- `oracle-thinkdeep` — Extended reasoning on terminal event handling architecture
