# Implementation Plan: Pretty Session UI

## Goal

Render Miso's Agent-owned `Session` as scrollback-matching, styled terminal session lines with full-width user blocks, assistant `ItemCard`s, and plain answer text.

This is a draft for review. Do not implement from it until approved.

## Assumptions

- Do not change the Agent domain model or provider event parsing.
- Extend configured themes to `default`, `catppuccin`, `dracula`, `gruvbox`, and `solarized` in this implementation.
- Use existing `ThinkingItem` and `ToolItem` structures when present in tests or future runtime data.
- Treat the current no-outer-panel layout as already structurally close; verify and preserve it rather than adding new chrome.

## Phase 1: Rendering Foundation

### T1: Expand UI theme roles

**Inputs:**
- Theme requirements from `design.md`
- Existing `UiTheme` in `src/ui/theme.rs`
- Existing composer usage of `accent`, `accent_bold`, `secondary`, and `primary_bold`

**Description:**
Add semantic theme roles needed by pretty session rendering while preserving existing composer and status behavior. Add roles for user block background, accent, and text, answer text, item card prefix and body text, thinking and tool accents, badge tones, pre text, diff add/delete/context, muted, and subtle text. Update theme constructors for `default`, `catppuccin`, `dracula`, `gruvbox`, and `solarized`.

**Files:**
- Modify: `src/ui/theme.rs`

**Validation:**
- Theme tests cover all configured themes and their new roles.
- Existing theme tests still pass.
- Composer still receives compatible styles from `UiTheme`.
- Unknown theme names still fall back to default.

### T2: Add semantic render block types

**Inputs:**
- Projection-only data model from `design.md`
- Existing agent types in `src/agent/types.rs`
- UI glossary terms in `src/ui/CONTEXT.md`

**Description:**
Introduce projection-only render types for `RenderBlock`, `UserBlock`, `ItemCard`, `AnswerBlock`, `ItemKind`, `BadgeRender`, `RenderedContentBlock`, and `RenderedPreLine` directly in `projection.rs`. Keep these types UI-only and non-provider-facing. Include helper behavior for mapping `ToolItemStatus` to badge text and tone and mapping lowercase tool-name prefixes to `ItemKind`.

**Files:**
- Modify: `src/ui/realm/projection.rs`

**Validation:**
- Unit tests cover tool-name mapping for known and unknown names.
- Unit tests cover status-to-badge mapping for pending, running, completed, and failed tools.
- Types do not require changes to `src/agent/types.rs`.

### T3: Project Session into render blocks

**Inputs:**
- Existing `render_session_lines` behavior in `src/ui/realm/projection.rs`
- Existing stability semantics for finalized, interrupted, and streaming assistant turns
- Existing `UserTurn::text()` and `AssistantTurn::response_text()` behavior

**Description:**
Add a pure block projection step that converts `Session` turns into semantic render blocks. User turns produce `UserBlock`s. `ThinkingItem`s and `ToolItem`s produce `ItemCard`s. `ResponseItem`s produce `AnswerBlock`s. Summary turns remain ignored for this slice. The projection must preserve turn and item order.

**Files:**
- Modify: `src/ui/realm/projection.rs`

**Validation:**
- User turns produce full-width user block data.
- Assistant response items produce answer blocks in item order.
- Thinking items produce thinking item cards.
- Tool items produce item cards with input and output content where available.
- Summary turns are ignored.
- Multiple assistant items retain original order.

## Phase 2: Styled Line Rendering

### T4: Render blocks to styled lines

**Inputs:**
- `UiTheme` roles from T1
- Render block types from T2
- Block projection from T3
- Rendering rules from `design.md`
- Existing terminal sanitization behavior in `src/ui/realm/text.rs`

**Description:**
Implement pure line rendering from render blocks to `ratatui::text::Line<'static>` inside `projection.rs`. User blocks render as full stream-width lines with subtle background styling and consistent indentation. Item cards render as prefix-and-indentation lines with badge text in the header when available. Answer blocks render as plain prose. Pre and diff content preserve line breaks and diff add/delete styling.

**Files:**
- Modify: `src/ui/realm/projection.rs`

**Validation:**
- User block lines are padded and styled to the provided stream width.
- Multi-line user turns retain consistent indentation.
- Item card headers contain kind, summary or input, and badge text.
- Item card bodies are indented.
- Answer blocks render as plain prose.
- Pre blocks preserve line order.
- Diff add and delete lines receive expected styles.
- Rendered output strips or neutralizes terminal control characters.

### T5: Apply truncation rules

**Inputs:**
- Truncation rules from `design.md`
- Tool and thinking body rendering from T4

**Description:**
Apply v1 truncation to thinking and tool item card bodies. Show at most five rendered body lines for thinking and tool items, followed by `... N lines hidden` when content is omitted. Do not truncate user blocks or answer blocks.

**Files:**
- Modify: `src/ui/realm/projection.rs`

**Validation:**
- Thinking bodies longer than five lines render five lines plus hidden-line marker.
- Tool bodies longer than five lines render five lines plus hidden-line marker.
- Hidden-line count is accurate.
- Five-line bodies do not show a hidden marker.
- User and answer blocks are not truncated.

## Phase 3: Projection Integration

### T6: Wire semantic rendering into session projection

**Inputs:**
- Existing `RenderedSession` and `LineCommitPlan` in `src/ui/realm/projection.rs`
- Existing tests in `src/ui/realm/projection.rs`
- Existing stability rules for streaming assistant partial lines

**Description:**
Update `render_session_lines` to use the new block projection and line renderer while preserving the `RenderedSession { lines, stable_line_count }` output shape. Adjust its interface to accept theme and stream width if needed by rendering. Preserve stable-prefix semantics: finalized and interrupted turns are stable, streaming assistant trailing partial output is not stable, and turns after an unstable streaming tail remain visible but uncommitted.

**Files:**
- Modify: `src/ui/realm/projection.rs`

**Validation:**
- Existing commit-plan tests still pass after expected output updates.
- Finalized user and assistant turns render as stable lines.
- Streaming assistant trailing partial line remains unstable.
- Pending user turns after a streaming tail remain visible but uncommitted.
- Stable line count matches the actual rendered line count after styling and truncation.
- Native scrollback commit planning remains monotonic.

### T7: Pass theme and stream width from the model

**Inputs:**
- Existing `Model::replan_session`
- Existing `Model::current_stream_height`
- Existing layout metrics and terminal size behavior in `src/ui/realm/model.rs`

**Description:**
Update the model to provide the projection renderer with the active theme and stream width. Use terminal width as the stream width for panel-less main rendering. Ensure replanning on snapshots, composer height changes, and stable flush uses the same rendered line shape so viewport and native scrollback match.

**Files:**
- Modify: `src/ui/realm/model.rs`

**Validation:**
- Snapshot handling updates the stream with styled rendered lines.
- `flush_stable_uncommitted_lines` uses the same projection parameters as live rendering.
- Stable lines inserted into terminal history match lines previously sent to the stream.
- Tests cover a non-default theme path where practical.
- No composer or status lines are inserted into native scrollback.

### T8: Keep StreamView as a styled text sink

**Inputs:**
- Existing `StreamView` `AttrValue::Text` path
- Existing `StreamView` sanitization behavior for `AttrValue::String`

**Description:**
Verify and, if needed, adjust `StreamView` so it remains a thin styled text sink. It should accept `AttrValue::Text` from the projection without converting it to plain strings, while keeping the legacy string path sanitized.

**Files:**
- Modify: `src/ui/realm/components/stream.rs`

**Validation:**
- `AttrValue::Text` preserves styled line content.
- `AttrValue::String` remains sanitized.
- `StreamView::state()` remains useful for tests without becoming the rendering source of truth.
- No new stream interactivity is introduced.

## Phase 4: Main UI Chrome Verification

### T9: Preserve panel-less main session layout

**Inputs:**
- Main session shape from `design.md`
- Existing layout in `src/ui/realm/model.rs`
- Existing boxed composer in `src/ui/realm/components/composer.rs`
- Existing plain status in `src/ui/realm/components/status.rs`

**Description:**
Ensure the normal main session view remains panel-less: stream section, boxed composer, plain status line. Do not add a full outer panel. Verify that layout tests reflect the panel-less structure and that stream height calculations still reserve only composer and status chrome.

**Files:**
- Modify: `src/ui/realm/model.rs`
- Modify: `src/ui/realm/components/composer.rs` only if composer box behavior needs explicit test coverage
- Modify: `src/ui/realm/components/status.rs` only if plain status behavior needs explicit test coverage

**Validation:**
- Layout tests assert stream, composer, and status areas are separate vertical regions.
- Composer remains bordered.
- Status remains plain text.
- No outer viewport panel is rendered or required.
- Stream section area is the only session-history rendering surface.

## Phase 5: End-to-End UI Projection Coverage

### T10: Add representative pretty session projection tests

**Inputs:**
- Mock session shape from the design discussion
- Existing agent domain structs in `src/agent/types.rs`
- Existing model fake terminal tests

**Description:**
Add representative tests that build a session containing a user turn, thinking item, tool item, edit-like tool item, and response item. Verify rendered session line text, style-relevant structure where feasible, truncation, and scrollback-matching behavior.

**Files:**
- Modify: `src/ui/realm/projection.rs`
- Modify: `src/ui/realm/model.rs`

**Validation:**
- Representative session renders user block, item cards, and plain answer in order.
- Tool and thinking body truncation appears in representative output.
- Hidden-line marker appears with correct count.
- Terminal history receives the same stable rendered session lines as the stream.
- Existing agent loop tests remain unaffected.

### T11: Run quality gates and update implementation notes

**Inputs:**
- Repository quality commands from `README.md`
- Final implementation diff

**Description:**
Run the relevant Rust quality gates and update the spec implementation notes if implementation reveals small design clarifications. Do not expand scope to provider or tool event generation.

**Files:**
- Modify: `docs/specs/2026-06-14-pretty-session-ui/design.md` only if implementation reveals a spec correction

**Validation:**
- `cargo test` passes.
- `cargo fmt --check` passes if formatting is part of the repo workflow.
- Any spec note added reflects actual implementation behavior.
- No provider parsing, agent tool execution, density controls, or new configured themes are introduced.

## Dependency Summary

- T1 and T2 can start independently.
- T3 depends on T2.
- T4 depends on T1, T2, and T3.
- T5 depends on T4.
- T6 depends on T3, T4, and T5.
- T7 depends on T6.
- T8 depends on T6 and T7.
- T9 depends on T7.
- T10 depends on T6, T7, T8, and T9.
- T11 depends on all implementation tasks.

## Open Plan Questions

None currently.
