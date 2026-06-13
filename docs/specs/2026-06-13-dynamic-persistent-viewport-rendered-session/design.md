# Dynamic Persistent Viewport Rendered Session

Status: draft for review

## Problem

Miso needs a live terminal UI that behaves like a normal terminal transcript while the user edits a multiline composer. The current dynamic inline viewport approach couples composer height to `Viewport::Inline(height)` recreation. Ratatui inline viewport creation reserves terminal rows relative to the current cursor position, so changing height during `Shift+Enter` can visibly move the UI even though the user has not submitted anything.

The desired model is Codex-like: the UI can grow and shrink its live viewport as input/composer height changes, but the terminal instance and viewport bookkeeping remain persistent. The status row and textarea remain visually stable at the bottom of the live viewport, not permanently pinned to the terminal bottom. The viewport remains compact and may move as it grows or shrinks; it is bottom-aligned only when needed to avoid overflowing the terminal. The problem is not dynamic height; the problem is recreating the inline viewport. Miso should keep `tui-realm` for component rendering and event routing while moving viewport mutation, scrollback insertion, and terminal row effects into the terminal bridge.

The agent owns the canonical `Session`. The UI renders that session into terminal lines. Stable rendered lines can move into native scrollback, while the live mutable tail remains in the active Ratatui viewport. On exit, everything remaining in the live viewport that is stable should be flushed to native scrollback.

## Scope

**In scope:**
- Codex-style dynamic viewport height that grows and shrinks with the rendered UI.
- Viewport-anchored main UI: status and textarea remain stable at the bottom of the live viewport while the stream area changes above them.
- Persistent terminal instance; do not recreate `Terminal::with_options(Viewport::Inline(height))` on composer line changes.
- `tui-realm` remains the UI framework for stream, composer, status, and event routing.
- Main layout order: stream section, composer, status.
- Composer grows by taking rows from the stream section until the viewport itself must grow.
- The live viewport remains compact and dynamically sized to the current UI, like Codex.
- When viewport growth would exceed the terminal bottom, scroll rows above the viewport upward and bottom-align the viewport.
- When the viewport shrinks, clear stale rows from the old/new viewport transition area.
- Render the agent-owned `Session` into line-oriented UI output.
- Track scrollback commitment by rendered line count, not session entry count.
- Flush stable rendered lines into native scrollback when the stream section needs space.
- Flush remaining stable rendered lines on exit.
- Composer overflow scrolls internally; no composer scrollbar in this version.
- Remove the standalone native/Ratatui separator line behavior from the current experimental work.

**Out of scope:**
- Stream scrollbar or composer scrollbar.
- User-controlled stream scrollback inside the live viewport.
- Making alternate screen the default main chat rendering mode.
- Session persistence or transcript export.
- Tool call/result rich rendering beyond line-oriented text placeholders supported by current session data.
- Reworking the agent loop or provider protocol.
- Exact markdown reflow/holdback for tables, code fences, or wrapped lines.

## User Stories

**US-1: Edit multiline input without moving the UI unexpectedly**
- As a user, I want `Shift+Enter` to grow the composer without recreating the viewport or making the UI jump unpredictably, so that editing feels stable.
- Given the composer has one line, when I add more lines, then the composer grows and the viewport is mutated persistently rather than recreated.
- Priority: must.

**US-2: Keep input anchored inside the live viewport**
- As a user, I want the composer and status to stay fixed at the bottom of the live viewport while I type.
- Given the live viewport changes height, when it redraws, then the composer/status area remains bottom-aligned inside the viewport even if the viewport itself moves.
- Priority: must.

**US-3: Keep a compact live UI footprint**
- As a user, I want the live UI to use only the rows it currently needs, so that terminal history above the UI remains visible.
- Given the composer shrinks, when the UI redraws, then the viewport shrinks and stale rows from the old viewport area are cleared.
- Priority: must.

**US-4: See the session tail while composing**
- As a user, I want the stream section to show the newest rendered session lines, so that I can keep recent context visible while typing.
- Given the session has more rendered lines than the stream section can fit, when the panel draws, then older stable lines are in native scrollback and the newest tail is visible.
- Priority: must.

**US-5: Preserve complete scrollback after exit**
- As a user, I want all session output visible in terminal scrollback after Miso exits, so that I can scroll and copy it like normal command output.
- Given Miso is exiting, when terminal restoration runs, then all remaining stable rendered session lines are inserted into native scrollback.
- Priority: must.

**US-6: Keep streaming text safe**
- As a user, I do not want partially rendered output to appear incorrectly in scrollback, so that scrollback remains a truthful record.
- Given an assistant response is streaming, when the stream section needs space, then only stable rendered lines are committed and the current unstable partial line remains in the live viewport.
- Priority: must.

## Constraints

- Native scrollback is non-negotiable.
- Miso must not use alternate screen for the default main chat UI.
- The agent owns the canonical `Session`; the UI owns only rendered projection and terminal commit bookkeeping.
- The viewport is live terminal space; native scrollback is terminal history.
- Once a line is inserted into native scrollback, it cannot be retracted or changed.
- `tui-realm` remains the UI framework.
- `tui-realm-textarea` remains acceptable for the composer; direct `tui-textarea` use is out of scope unless the wrapper blocks internal composer scrolling.
- The render callback must remain compatible with `tui-realm` component rendering, which expects Ratatui frame semantics.

## Context

### Codex Rendering Model

Codex uses a custom Ratatui terminal wrapper for the normal TUI. Its main chat UI is composed as a flex layout: active transcript/live cell gets flexible space and the bottom pane/composer gets fixed desired space. Finalized items are emitted as history cells; the live mutable item stays as the active cell until flushed. Streaming uses a stable/tail split: stable lines can be committed through a queue, while mutable tail remains live.

Codex allows alternate screen by default, but the normal main chat path does not need alternate screen. It enters alternate screen for overlays such as transcript, diff, pickers, and pagers. When Codex enters alternate screen, it expands the viewport to full terminal size.

The Miso target is the default inline chat behavior: persistent dynamic viewport, native scrollback for finalized history, and explicit UI copy/transcript behavior later if needed.

### Existing Architecture

The current realm UI model owns `Application<Id, UiMsg, AgentEvent>`, a terminal bridge, an agent command sink, latest render projection, turn/status state, and composer line count. `Model::view()` computes a dynamic viewport height from stream/status/composer sizes and calls `terminal.draw_with_height(viewport_height, ...)`.

The current `RealmTerminal::draw_with_height()` recreates `Terminal::with_options(Viewport::Inline(height))` when the requested height changes. Ratatui documents inline viewports as anchored to the backend cursor row at initialization, and initialization may append lines to reserve space. This makes inline viewport recreation the wrong mechanism for composer growth.

The current projection logic in `src/ui/realm/projection.rs` is entry-oriented:
- `RenderProjection::committed_count` counts committed session entries.
- `project_session_snapshot()` emits finalized assistant entries as `history` lines.
- Streaming assistant text becomes `live_text`.
- User messages and tool entries are not yet rendered into the live stream projection.

This spec changes the projection unit from session entries to rendered lines so that the stream section can shrink/grow independently of entry boundaries.

### Current Composer

The composer is backed by `tui-realm-textarea`. It tracks `line_count` from component state and emits `UiMsg::ComposerChanged(line_count)`. The underlying `tui-textarea` widget already manages internal viewport state and keeps the cursor visible when the visible textarea area is smaller than the text. No scrollbar is required for this version.

### Current Terminal Bridge

`RealmTerminal` supports:
- drawing a Ratatui frame;
- inserting lines before the inline viewport via `Terminal::insert_before`;
- restoring cursor/raw mode/keyboard enhancement flags.

The bridge should continue owning native scrollback insertion. The change is that draw height changes should mutate persistent viewport state rather than recreate `Viewport::Inline(height)`.

### Current Experimental Work To Supersede

The worktree currently contains exploratory changes that add a native separator print, `last_area`, and cursor movement before inline viewport recreation. This spec supersedes that direction. The implementation should remove that behavior rather than build on it.

## Approaches Considered

### Approach A: Recreate Dynamic Inline Viewport

Recreate `Viewport::Inline(height)` whenever composer height changes.

**Pros:**
- Compact terminal footprint.
- Simple mental mapping from content height to terminal viewport height.

**Cons:**
- Inline viewport creation reserves terminal rows relative to cursor position.
- `Shift+Enter` can move the UI even though the user has not submitted content.
- Hard to reason about native scrollback because editing causes terminal layout side effects.

**Complexity:** Low implementation complexity, high behavioral risk.

### Approach B: Stable Viewport With Full Panel And Elastic Stream Section

Reserve a bounded viewport once. Draw a panel that fills the viewport. The stream section absorbs extra vertical space; the composer grows by shrinking stream. When rendered session lines exceed stream capacity, stable older lines are inserted into native scrollback.

**Pros:**
- Avoids inline viewport recreation during editing.
- Keeps composer growth purely inside Ratatui layout.
- Keeps `tui-realm` integration straightforward.

**Cons:**
- Does not match Codex's compact dynamic main UI footprint.
- Wastes visible terminal space when the current UI needs fewer rows than the reserved viewport.
- Pushes more behavior into the rendered-line projection instead of solving viewport mutation directly.

**Complexity:** Medium.

### Approach C: Dynamic Persistent Viewport With Standard Ratatui Frame

Keep one terminal instance alive. Compute the desired UI height each draw. If height changes, mutate the viewport area in-place while preserving a standard Ratatui frame for `tui-realm` component rendering.

**Pros:**
- Matches Codex's compact dynamic inline UI behavior.
- Keeps composer/status bottom-aligned within the live viewport.
- Avoids `Viewport::Inline(height)` recreation and cursor anchoring side effects.
- Keeps `tui-realm` as the component framework.
- Preserves normal Ratatui frame rendering for stream/composer/status components.

**Cons:**
- Ratatui may not expose all inline viewport mutation hooks publicly.
- If using `Viewport::Fixed(Rect)` to gain `Terminal::resize(Rect)`, `Terminal::insert_before()` no longer applies and history insertion must be custom.
- Requires careful terminal escape handling for growth, shrink, and native scrollback insertion.

**Complexity:** Medium-high.

**Recommendation:** Approach C.

Approach C matches the product model and Codex behavior while preserving `tui-realm`. The bug is caused by recreating inline viewports, not by changing viewport height. Miso should keep dynamic height, but make viewport changes persistent and terminal-aware.

## Architecture

### Target UI Shape

```text
╭────────────────────────────╮
│ rendered session tail      │
├────────────────────────────┤
│ composer line 1            │
│ composer line 2            │
├────────────────────────────┤
│ status                     │
╰────────────────────────────╯
```

The live viewport remains compact and dynamic. The status row is the bottom-most UI row inside the viewport. The composer sits immediately above status. The stream section is the only elastic section above the composer. Composer growth first reduces stream height. When the UI needs more rows, the viewport grows by mutating its persistent area. If growth would run past the terminal bottom, the terminal bridge scrolls rows above the viewport upward and bottom-aligns the viewport. If the viewport cannot grow further, stable stream lines are committed into native scrollback and the composer scrolls internally as needed.

### Viewport Anchor Invariant

During normal inline rendering:

```text
status.bottom() = viewport.bottom()
composer.bottom() = status.top()
stream.bottom() = composer.top()
```

The status and textarea should not drift within the live viewport as composer height changes. The viewport itself may move or resize, matching Codex's compact dynamic inline behavior.

### Core Invariant

During runtime:

```text
native scrollback + stream section + mutable live tail = rendered session
```

After exit:

```text
native scrollback = stable rendered session
```

This is a rendered-line invariant, not a session-entry invariant. The session remains the canonical domain object; rendered lines are UI projection.

### Functional Core

Introduce a small pure projection module responsible for rendered session line decisions.

```rust
struct RenderedSession {
    lines: Vec<RenderedLine>,
    stable_line_count: usize,
}

struct RenderedLine {
    line: Line<'static>,
}

struct LineCommitPlan {
    newly_committed: Vec<Line<'static>>,
    next_committed_line_count: usize,
    visible_tail: Vec<Line<'static>>,
}
```

Responsibilities:
- Convert `Session` into rendered lines.
- Mark how many rendered lines are stable.
- Given `committed_line_count` and `stream_height`, compute which stable lines should be inserted into native scrollback and which lines remain visible.
- Keep the commit cursor monotonic.

The projection logic is pure and should be unit tested without terminal IO.

### Effectful Edge

`RealmTerminal` remains the effectful terminal adapter.

Responsibilities:
- initialize one terminal instance;
- draw frames into the current live viewport;
- grow/shrink/move the viewport without recreating the terminal;
- insert committed rendered lines into native scrollback above the live viewport;
- flush remaining lines on restore/exit;
- restore terminal state.

`RealmTerminal` should not recreate `Viewport::Inline(height)` for composer changes.

### Tui-Realm Compatibility

`tui-realm` remains responsible for component rendering and event routing. The terminal bridge must present a Ratatui-compatible frame to `Application::view(...)`.

This means the preferred implementation should avoid importing Codex's custom `Frame` type directly. Viable options are:
- use `Viewport::Fixed(Rect)` plus `Terminal::resize(Rect)` to mutate the rendered frame area while keeping standard Ratatui frames, then implement custom native scrollback insertion;
- patch/vendor a minimal Ratatui terminal adapter that exposes viewport area mutation while preserving Ratatui frame semantics expected by `tui-realm`;
- only if necessary, build a custom terminal compatible enough with `tui-realm` frame usage, but this is the highest-risk path.

### Dynamic Viewport Rules

Inputs:
- current terminal screen size;
- previous viewport area;
- desired UI height;
- desired UI width.

Rules:
- `new_area.height = min(desired_height, terminal_height)`.
- `new_area.width = terminal_width`.
- Start from the previous viewport area and adjust its height/width; do not recompute from the current cursor row.
- If `new_area.bottom() > terminal_height`, scroll rows above the viewport upward by the overflow and set `new_area.y = terminal_height - new_area.height`.
- If the viewport grows but still fits, preserve the existing anchor where possible and clear/repaint the newly exposed viewport rows.
- If the viewport shrinks, clear stale cells from the old/new transition area, then repaint the new viewport.
- If the viewport moves or size changes, invalidate the draw buffer so the next frame fully repaints the live viewport.
- Do not perform terminal initialization that reserves rows relative to the current cursor during composer changes.

### Model Responsibilities

`Model` orchestrates between session snapshots, projection, components, and terminal effects.

New/changed model state:
- replace or supplement `RenderProjection::committed_count` with `committed_line_count`;
- store current rendered visible tail in the stream component;
- store enough pending rendered lines to flush on exit if they remain stable and uncommitted;
- retain `composer_line_count` for layout;
- retain latest `Session` so composer changes can re-plan visible/committed lines without waiting for a new agent event.

On `SessionSnapshot`:
1. Render the session into `RenderedSession`.
2. Compute current desired viewport height and stream height from terminal size and composer height.
3. Use `LineCommitPlan` to commit stable overflow lines via `terminal.insert_history`.
4. Update committed line cursor only if terminal insertion succeeds.
5. Render the visible tail into the stream component.
6. Update status and redraw.

On `ComposerChanged`:
1. Update composer line count.
2. Recompute desired viewport height and stream height.
3. Re-run the line commit plan for the latest rendered session.
4. Commit stable overflow lines if needed.
5. Redraw using persistent viewport mutation, not terminal recreation.

On exit:
1. Render current session projection.
2. Insert all remaining stable uncommitted rendered lines.
3. Restore terminal.

### Layout Rules

Panel rows:
- optional outer border top/bottom: 2;
- stream/composer divider: 1 if a bordered panel is used;
- composer/status divider: 1 if a bordered panel is used;
- status: 1;
- stream: at least 1 when there is any session tail to show;
- composer: dynamic, at least 1 visible text row.

Viewport anchoring:
- status is allocated first from the bottom of the viewport;
- composer is allocated immediately above status;
- stream receives the remaining rows above composer;
- viewport height changes may move the viewport, but status/composer remain bottom-aligned within it.

Composer visible text rows:
- preferred: composer line count;
- maximum: terminal height minus fixed chrome, status, and minimum stream;
- overflow: handled internally by textarea.

The first implementation may keep the existing `tui-realm-textarea` border if removing it blocks progress, but the final visual model should avoid double borders if the main panel provides composer boundaries.

### Line Stability

A rendered line is stable when inserting it into native scrollback will never need to be retracted or changed.

Initial rules:
- finalized user entries are stable;
- finalized assistant entries are stable;
- interrupted assistant entries are stable;
- complete newline-terminated lines from a streaming assistant entry are stable;
- the current trailing partial streaming line is not stable;
- future tool call/result entries are stable only when their session entry status says they are no longer streaming/mutable.

Markdown reflow holdback is out of scope. The first implementation is line-oriented.

### Commit Plan Algorithm

Inputs:
- `rendered.lines.len()`;
- `rendered.stable_line_count`;
- `committed_line_count`;
- `stream_height`.

Compute:
1. `target_visible_start = rendered.lines.len().saturating_sub(stream_height)`.
2. `commit_until = min(rendered.stable_line_count, target_visible_start)`.
3. `next_committed = max(committed_line_count, commit_until)`.
4. `newly_committed = rendered.lines[committed_line_count..next_committed]`.
5. `visible_tail = rendered.lines[next_committed..]`, truncated to newest `stream_height` lines only if all omitted lines are already committed or stable enough to commit.

The algorithm must never move `committed_line_count` backward.

If terminal insertion fails, keep the previous committed cursor and render all uncommitted text still needed in the stream section, matching current failure behavior.

## API Design

No external API changes.

Internal projection interfaces should be small and pure:

```rust
fn render_session_lines(session: &Session) -> RenderedSession;

fn plan_line_commit(
    rendered: &RenderedSession,
    committed_line_count: usize,
    stream_height: u16,
) -> LineCommitPlan;
```

The terminal trait should preserve dynamic draw height while changing its implementation from recreation to persistent mutation:

```rust
trait MisoTerminal {
    fn draw_with_height<F>(&mut self, height: u16, render: F) -> io::Result<()>
    where
        F: FnOnce(&mut Frame<'_>);

    fn size(&self) -> io::Result<(u16, u16)>;

    fn viewport_size(&self) -> io::Result<(u16, u16)>;

    fn insert_history(&mut self, lines: Vec<Line<'static>>) -> io::Result<()>;

    fn restore(&mut self) -> io::Result<()>;
}
```

`draw_with_height` should remain as the model-facing API because the UI height is intentionally dynamic. Its implementation must stop recreating `Viewport::Inline(height)`.

## Data Model

No persisted data changes.

Runtime model changes:
- `committed_line_count: usize` replaces entry-based `committed_count` for scrollback insertion.
- `latest_session: Option<Session>` or equivalent retained projection source is needed so composer changes can re-plan visible/committed lines without waiting for a new agent event.
- `RenderedSession` is a derived value and should not become canonical state.

## Trade-offs

### Why dynamic persistent viewport instead of stable viewport

Stable viewport avoids terminal cursor anchoring side effects, but it does so by giving up Codex's compact dynamic UI footprint. Persistent viewport mutation solves the underlying problem directly: height can change, but terminal initialization side effects do not repeat. Composer and status are anchored to the live viewport, matching Codex, while the viewport itself stays compact and dynamic.

### Why line cursor instead of entry cursor

The current entry cursor is simple, but stream capacity is line-based. Composer growth can reduce stream section height by one row at a time; committing whole entries is too coarse and cannot keep the stream section naturally full.

### Why keep tui-realm

`tui-realm` already gives Miso useful component isolation, event routing, and textarea integration. Codex's custom `Renderable` system is useful inspiration, but copying it wholesale would replace the current UI framework. Miso should adopt Codex's terminal behavior below the component layer, not replace the component layer itself.

### Why no alternate screen by default

Native scrollback is a requirement. Codex uses alternate screen for overlays and pagers, but the default main chat behavior Miso needs is inline terminal rendering with native scrollback.

### Why no scrollbar now

The current composer already scrolls internally through `tui-textarea`. A visible scrollbar requires either an approximate cursor-based indicator or deeper access to underlying textarea viewport state. It is unnecessary for the first version of this panel model.

## Testing Strategy

Unit test the pure projection module:
- finalized user and assistant entries render into stable lines;
- streaming assistant trailing partial line is not stable;
- streaming assistant complete lines before the trailing partial are stable;
- commit plan keeps newest lines visible for a given stream height;
- commit cursor is monotonic;
- composer-driven stream shrink commits only stable rendered lines.

Terminal bridge tests:
- `draw_with_height` does not recreate the terminal on height changes;
- viewport grows when requested height increases;
- viewport shrinks when requested height decreases;
- status and textarea remain bottom-aligned within the viewport across composer line changes;
- growth past terminal bottom scrolls rows above the viewport upward and bottom-aligns the viewport;
- shrink clears stale rows from the old/new transition area;
- history insertion lands above the current live viewport after viewport size changes.

Model tests:
- `ComposerChanged` can change viewport height without terminal recreation;
- composer growth reduces stream height and can trigger `insert_history` for stable overflow;
- composer shrink clears stale rows from the old viewport area and updates the visible layout;
- submitted user messages appear in rendered session tail after the agent snapshot includes them;
- terminal insertion failure does not advance committed line cursor;
- exit/restore flushes remaining stable uncommitted rendered lines.

Render tests:
- layout order is stream, composer, status;
- status appears below composer;
- composer grows while stream shrinks;
- status and composer remain anchored to the bottom of the live viewport;
- composer overflow keeps status visible;
- no standalone native/Ratatui separator line is emitted.

Manual verification:
- `cargo run` shows the UI directly below existing terminal output;
- `Shift+Enter` grows composer without dropping the whole UI;
- the status row and textarea remain at the bottom of the live viewport while typing and deleting lines;
- deleting composer lines shrinks the UI and clears stale rows;
- submitted messages and assistant output appear in stream section;
- older stable session lines move into native scrollback as space is needed;
- after exit, native scrollback contains the full stable rendered session.

## Open Questions

- Can `Viewport::Fixed(Rect)` plus `Terminal::resize(Rect)` provide enough viewport mutation while preserving `tui-realm` compatibility, or do we need a minimal Ratatui terminal adapter?
- If `Viewport::Fixed(Rect)` is used, should Miso port a small Codex-style scroll-region history insertion path immediately, since Ratatui `insert_before()` is inline-viewport-specific?
- Should tool calls/results have a dedicated rendered line format in this version, or is plain text placeholder formatting enough until protocol v2 expands?
- Should interrupted assistant entries include an explicit visual marker in rendered session lines?
- Should markdown holdback be added later for reflow-prone blocks such as tables and code fences?

## Implementation Plan Draft

Status: draft for review

### Planning Assumptions

- Use `Viewport::Fixed(Rect)` plus `Terminal::resize(Rect)` as the first implementation path for persistent viewport mutation.
- Implement custom native history insertion because Ratatui `Terminal::insert_before()` is inline-viewport-specific.
- Render user messages as simple stable rendered text lines in the stream projection.
- Render tool entries as plain placeholder lines if present; richer tool rendering remains out of scope.
- Keep terminal-width reflow and markdown holdback out of scope for this version.

### Phase P1: Rendered-Line Projection Core

#### T1: Implement Rendered-Session Projection

**Inputs:**
- `Session`, `Entry`, `Role`, and `EntryStatus` in `src/agent/types.rs`.
- Current projection behavior in `src/ui/realm/projection.rs`.
- Line stability rules from this spec.

**Description:**
Replace entry-oriented projection with pure rendered-line projection. Introduce `RenderedSession`, `RenderedLine`, and `LineCommitPlan`. Render finalized user entries, finalized/interrupted assistant entries, and stable complete streaming lines. Keep trailing streaming partial lines uncommitted. Preserve sanitization before text reaches terminal rendering.

**Files:**
- Modify `src/ui/realm/projection.rs`.
- Modify `src/ui/realm/types.rs` if projection state types move there.

**Validation:**
- Unit tests cover stable finalized user and assistant lines.
- Unit tests cover streaming stable-prefix lines plus unstable trailing partial text.
- Unit tests cover monotonic commit cursor behavior.
- Unit tests cover stream-height visible tail behavior.
- Unit tests cover terminal-control sanitization.

#### T2: Replace Entry Cursor State With Line Cursor State

**Inputs:**
- Existing `RenderProjection` in `src/ui/realm/types.rs`.
- Rendered projection output from T1.

**Description:**
Replace `committed_count` with `committed_line_count`. Store visible rendered tail state in a form usable by the stream component. Keep the committed cursor monotonic and advance it only after terminal insertion succeeds.

**Files:**
- Modify `src/ui/realm/types.rs`.
- Modify `src/ui/realm/model.rs`.

**Validation:**
- Model tests prove failed history insertion does not advance the cursor.
- Existing entry-count assumptions are removed from projection/model state.

### Phase P2: Stream And Layout Shape

#### T3: Make Stream Rendering Line-Oriented

**Inputs:**
- Current stream component in `src/ui/realm/components/stream.rs`.
- Rendered tail output from T1 and T2.

**Description:**
Update `StreamView` to render projected lines rather than only one `SafeText` string. Keep sanitization responsibility at the projection/text boundary. Preserve existing component behavior where possible.

**Files:**
- Modify `src/ui/realm/components/stream.rs`.
- Modify `src/ui/realm/model.rs` call sites.

**Validation:**
- Component tests render multiple projected lines.
- Existing stream sanitization tests still pass or are updated to the new boundary.

#### T4: Centralize Layout Metrics And Reorder Main UI

**Inputs:**
- Current layout in `src/ui/realm/model.rs`.
- Composer line-count behavior in `src/ui/realm/components/composer.rs`.
- Target layout order from this spec: stream, composer, status.

**Description:**
Extract shared layout metric calculation for desired viewport height, composer visible height, status height, and stream height. Change layout order to stream, composer, status. Allocate status from the bottom, composer immediately above status, and stream above composer. Remove the current 80% terminal-height cap in favor of `min(desired_height, terminal_height)`.

**Files:**
- Modify `src/ui/realm/model.rs`.

**Validation:**
- Render/layout tests prove status is below composer.
- Composer growth shrinks stream before overflow.
- Status remains bottom-most inside the live viewport.

### Phase P3: Persistent Terminal Viewport

#### T5: Replace Inline Viewport Recreation With Persistent Fixed Viewport Mutation

**Inputs:**
- Current `RealmTerminal` in `src/ui/realm/terminal.rs`.
- Ratatui `Viewport::Fixed(Rect)` and `Terminal::resize(Rect)` behavior.
- Dynamic viewport rules from this spec.

**Description:**
Stop recreating `Terminal::with_options(Viewport::Inline(height))` on height changes. Remove standalone native separator behavior, `last_area`, and the cursor-position recreation workaround. Track bridge-owned viewport area. Grow, shrink, move, and invalidate the viewport through persistent mutation. Clear stale rows after shrink and force repaint when the viewport changes.

**Files:**
- Modify `src/ui/realm/terminal.rs`.

**Validation:**
- Terminal tests prove `draw_with_height` does not recreate terminal on height changes.
- Tests cover grow, shrink, stale-row clearing, and full repaint invalidation through extracted helper logic where possible.
- Manual verification confirms `Shift+Enter` grows composer without full UI jump.

#### T6: Implement Custom Native History Insertion For Fixed Viewport

**Inputs:**
- Existing `insert_history(Vec<Line<'static>>)` behavior.
- Ratatui/crossterm scrolling-region support.
- Bridge-owned viewport area from T5.

**Description:**
Replace reliance on inline-only `Terminal::insert_before()`. Insert committed rendered lines into native scrollback above the live viewport. Preserve current live viewport content and repaint after insertion. Handle viewport-at-bottom and full-height viewport cases conservatively.

**Files:**
- Modify `src/ui/realm/terminal.rs`.

**Validation:**
- Terminal tests cover history insertion above the viewport after viewport size changes.
- Tests cover full-height viewport fallback behavior.
- Manual verification confirms older stable lines appear in native terminal scrollback.

### Phase P4: Model Orchestration

#### T7: Re-Plan Rendered Lines On Session Snapshots And Composer Changes

**Inputs:**
- Projection from P1.
- Layout metrics from T4.
- Terminal insertion from T6.

**Description:**
Store the latest `Session` in `Model`. On `SessionSnapshot`, render session lines, compute stream height, plan commits, insert stable overflow, update the line cursor, and update the visible stream tail. On `ComposerChanged`, re-run the same planning against the retained latest session. Keep insertion failure behavior conservative: no cursor advance and no line loss.

**Files:**
- Modify `src/ui/realm/model.rs`.
- Modify `src/ui/realm/types.rs` if needed.

**Validation:**
- Model tests cover `ComposerChanged` re-planning without a new snapshot.
- Model tests cover composer growth committing stable overflow.
- Model tests cover streaming partial tail not being committed.
- Model tests cover insertion failure preserving uncommitted visible content.

#### T8: Flush Remaining Stable Lines Before Restore

**Inputs:**
- Projection from P1.
- Latest session state from T7.
- Terminal restore path in `src/ui/realm/model.rs` and `src/ui/realm/terminal.rs`.

**Description:**
Before terminal restore on exit, render the current session and insert all remaining stable uncommitted lines. Keep terminal restore responsible only for raw mode, cursor, keyboard flags, and terminal cleanup. Do not flush unstable trailing streaming partials.

**Files:**
- Modify `src/ui/realm/model.rs`.
- Modify `src/ui/realm/terminal.rs` only if trait/API adjustment is required.

**Validation:**
- Model tests cover restore flushing stable uncommitted lines.
- Model tests cover unstable streaming partial not being inserted.
- Manual verification confirms stable transcript remains in native scrollback after exit.

### Phase P5: Verification

#### T9: Update Focused Tests And Run Quality Gates

**Inputs:**
- Completed implementation from P1 through P4.
- Existing Rust test organization and commands.

**Description:**
Add or update unit tests in projection, model, stream component, and terminal bridge. Prefer pure helper tests for terminal viewport math and command planning. Avoid expanding live terminal/raw-mode tests beyond minimal smoke coverage.

**Files:**
- Modify `src/ui/realm/projection.rs`.
- Modify `src/ui/realm/model.rs`.
- Modify `src/ui/realm/terminal.rs`.
- Modify `src/ui/realm/components/stream.rs`.

**Validation:**
- `cargo fmt --check` passes.
- `cargo check` passes.
- `cargo test --lib ui::realm` passes.
- `cargo test --test agent_loop` passes.
- `cargo test` passes.
