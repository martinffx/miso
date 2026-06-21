# Pretty Session UI

Status: draft for review

## Problem

Miso's current UI renders the Agent-owned `Session` as mostly plain line-oriented text. That preserves terminal behavior, but it does not make the session easy to scan once assistant turns contain multiple items such as thinking, shell activity, reads, edits, and final answers.

The desired experience is closer to the provided mockup: user turns are visually distinct, assistant activity is grouped into readable item cards, important results and edits stand out, and final answers remain easy to scan.

## Scope

**In scope:**
- Render user turns as visually distinct user blocks.
- Render assistant response items as answer blocks.
- Render assistant thinking and tool items as item cards when those items exist in the `Session`.
- Add semantic render blocks between `Session` and terminal lines.
- Preserve the existing native scrollback and stable-line commit model.
- Add theme roles for user blocks, item cards, badges, pre blocks, diff additions and deletions, and answer text.
- Add Dracula, Gruvbox, and Solarized as configured Miso themes alongside `default` and `catppuccin`.
- Use the provided HTML/TypeScript mockup and JSON fixture as the visual and data reference.
- Keep projection and render functions pure enough to unit test without terminal IO.

**Out of scope:**
- Provider parsing for real thinking and tool events.
- Real shell, read, edit, and search event generation.
- New agent execution tools.
- Per-card keyboard navigation or per-card expand/collapse.
- Mouse interaction.
- Syntax highlighting.
- Markdown parsing beyond plain paragraphs and preformatted blocks.
- Density controls or alternate compact and expanded presentation modes.

## User Stories

**US-1: Distinguish user input**
- As a user, I want my submitted turns to stand apart visually, so that I can quickly find my instructions in the session.
- Given a `UserTurn`, when the UI renders the Session Projection, then the turn appears as a foreground-only `> `-prefixed user block that is easy to scan in the stream.
- Priority: must.

**US-2: Scan assistant activity**
- As a user, I want assistant activity grouped into item cards, so that I can see what the agent did before its final answer.
- Given an assistant turn with thinking or tool items, when the UI renders it, then each item appears as an ordered item card with prefix header, summary, and status badge text where available.
- Priority: must.

**US-3: Keep long tool and thinking output readable**
- As a user, I want long tool and thinking output truncated in place, so that session history stays readable without hiding that more content existed.
- Given a thinking or tool item with more than five rendered body lines, when the UI renders it, then only the first five lines are shown followed by a hidden-line marker.
- Priority: must.

**US-4: Preserve assistant conclusions as calm prose**
- As a user, I want the assistant's final answer to read like normal prose after the activity above it, so that the conclusion is easy to copy and understand.
- Given an assistant response item, when it renders after thinking and tool items, then it appears as plain answer text with spacing rather than boxed card chrome.
- Priority: must.

**US-5: Preserve terminal scrollback behavior**
- As a user, I want the prettier UI to keep Miso's normal terminal history behavior, so that stable output remains available in native scrollback.
- Given stable rendered lines overflow the stream section, when the UI replans the session tail, then stable lines are committed using the existing rendered-line cursor model and match the lines previously shown in the stream section.
- Priority: must.

## Constraints

- The Agent owns the canonical `Session`.
- The UI renders a `Session Projection`; it must not own session history.
- Native scrollback remains append-only and cannot receive unstable mutable lines.
- The live stream section renders the visible tail only.
- Native scrollback must match the stream section's rendered session lines.
- Native scrollback must not include the composer, status line, cursor state, or other live viewport chrome.
- The current terminal bridge and viewport model should remain intact.
- Rendering must use Ratatui styles, not embedded ANSI escape sequences.
- Current live providers only populate response text; rich item cards depend on existing or future `Thinking` and `Tool` items.
- This feature expands configured themes to `default`, `catppuccin`, `dracula`, `gruvbox`, and `solarized`.

## Context

The current UI pipeline is line-oriented:

```text
Session -> RenderedSession { lines, stable_line_count } -> commit plan -> StreamView
```

Current relevant seams:

- `src/ui/realm/projection.rs` converts `Session` into rendered lines.
- `src/ui/realm/model.rs` owns snapshot handling, commit planning, and stream updates.
- `src/ui/realm/components/stream.rs` renders a single `Paragraph`.
- `src/ui/theme.rs` contains a small set of theme roles.
- `src/agent/types.rs` already models `Turn::User`, `Turn::Assistant`, `Item::Response`, `Item::Thinking`, and `Item::Tool`.

The key limitation is that the projection throws away structure too early. Once everything is flattened into lines, the UI cannot reason about user blocks, item cards, badges, truncation rules, or item boundaries.

The provided HTML/TypeScript mockup and JSON fixture are a visual and structural reference for the first version. They define the target shape for user blocks, assistant item cards, answer blocks, status badges, and theme semantics. They are not a direct implementation target because Miso's shipping UI is the Rust terminal UI under `src/ui/realm`.

During grillme review, the following product language and rendering decisions were resolved:

- Use `ItemCard`, not `EventCard`, for durable assistant item rendering.
- Use `Rendered Content Block`, not `EventBodyBlock`, for UI-only content inside rendered assistant structures.
- Drop the outer panel for the main session UI.
- Keep the composer boxed and the status line plain.
- Render user turns as foreground-only `> `-prefixed blocks.
- Render assistant item cards as prefix-plus-indentation structures.
- Render final assistant answers as plain prose.

## Architecture

Use Approach 1: **Block-Based Session Projection With Pure Render Functions**.

The functional core is a structured render projection:

```text
Session -> RenderBlock[] -> RenderedSessionLines
```

The effectful edge remains the existing terminal and model layer:

```text
RenderedSessionLines -> commit plan -> native scrollback + StreamView
```

The new module boundary should be deep enough to earn its keep:

- Projection decides what semantic blocks exist.
- Render functions decide how each block becomes styled terminal lines.
- Model decides when lines commit to native scrollback.
- Terminal bridge decides how lines are inserted or drawn.

Proposed render block vocabulary:

```rust
enum RenderBlock {
    UserBlock(UserBlock),
    ItemCard(ItemCard),
    AnswerBlock(AnswerBlock),
}
```

Item cards represent assistant thinking and tool-like activity:

```rust
enum ItemKind {
    Thinking,
    Shell,
    Search,
    Read,
    Edit,
    Web,
    Docs,
    Git,
    Permission,
    Error,
    Unknown,
}
```

Renderable content blocks mirror the useful subset of the mockup:

```rust
enum RenderedContentBlock {
    Paragraph(ParagraphBlock),
    Pre(PreBlock),
}
```

### Functional Core

The functional core should remain pure and testable:

- `project_session_blocks(session)` derives semantic blocks from agent domain state.
- `render_blocks_to_lines(blocks, theme, width)` converts those blocks into styled `Line<'static>` output plus stability metadata.
- `plan_line_commit(...)` continues to decide which stable lines move to native scrollback and which lines remain visible.

### Effectful Edge

The effectful edge stays where terminal IO already lives:

- `Model` reacts to session snapshots.
- `RealmTerminal` inserts committed lines into native scrollback and redraws the live viewport.
- `StreamView` remains the mounted stream component, but it renders richer styled lines instead of only plain paragraph text.

### Main Session Shape

The main session UI should not use an outer viewport panel. The stream section is the canonical rendered session surface, and the lines shown there are the same lines that later commit to native scrollback.

The live viewport chrome should be limited to:

- a single blank spacer row between the stream section and the boxed composer;
- the boxed composer below the stream section;
- the plain status line below the composer.

That yields this target shape:

```text
> Fix the failing auth tests and explain what changed.

> shell     pnpm test auth                           failed · 4.2s
  FAIL tests/auth/session.test.ts
  Expected status 200, received 401

Fixed. Optional-session routes no longer reject requests before checking auth.

╭──────────────────────────────────────────────────────────────╮
│ Add a regression test                                        │
╰──────────────────────────────────────────────────────────────╯
auth: ok · branch fix-auth · model gpt-5.5
```

## Rendering Rules

User blocks:
- Render each `UserTurn` with a leading `> ` prefix using foreground-only styling, without a colored background fill.
- Use user-specific theme roles for accent and text styling.
- Render multi-line user turns with the same `> ` prefix on each rendered line.
- Preserve submitted text order and sanitization.
- Reserve one trailing column of wrap margin before user text wraps at the stream edge.

Assistant answer blocks:
- Render `ResponseItem` text as plain answer prose with spacing rather than boxed chrome.
- Merge consecutive `ResponseItem`s inside one assistant turn into a single prose block while preserving boundaries around intervening thinking or tool items.
- Apply the assistant turn's subtle background styling across the full stream width for answer prose lines.
- Indent assistant answer prose by one leading space inside that background band.
- Reserve one trailing column of wrap margin before assistant answer text wraps at the stream edge.
- Add one full-width assistant-colored blank padding line above and below each rendered assistant turn.
- Streaming assistant response remains unstable until finalized or interrupted.
- Finalized and interrupted response lines become stable.

Item cards:
- Render `ThinkingItem` as `ItemKind::Thinking`.
- Render `ToolItem` as an item card derived from `ToolItem.name`.
- Treat completed thinking items and completed or failed tool items as stable for native scrollback purposes; active thinking and pending or running tools remain unstable while the assistant turn streams.
- Map lowercase tool-name prefixes to `Shell`, `Search`, `Read`, `Edit`, `Web`, `Docs`, `Git`, `Permission`, or `Error`.
- Unknown tools fall back to `Unknown` styling.
- Header uses an indented prefix layout, including kind or title, summary-like input, and badge text when available.
- Tool-item header summaries use a bounded first-line preview rather than full multiline input.
- Body includes input and output blocks where useful.
- Apply the assistant turn's subtle background styling across the full stream width for item-card lines.
- Indent assistant item headers by one leading space and item bodies by a shallow nested inset inside that background band to create a box-like modal feel without explicit borders.
- Reserve one trailing column of wrap margin before assistant item body text wraps at the stream edge.

Spacing:
- Insert one blank line between rendered assistant items in the same assistant turn.
- Insert one blank line between rendered top-level turns.
- Add one assistant-colored blank padding line above and below each assistant turn.
- Reserve one viewport-only blank row between the stream section and the composer; this spacer does not participate in native scrollback.
- Do not add leading or trailing top-level separator lines outside the rendered turns themselves.

Truncation:
- Tool item card bodies truncate after five logical body lines.
- Thinking item card bodies truncate after five logical body lines.
- Truncated bodies append a hidden-line marker in the form `... N lines hidden`, where `N` counts hidden logical lines.
- User blocks and final answer blocks do not truncate in v1.

Preformatted and diff content:
- Render preformatted output with preserved line breaks.
- Render diff lines with add and delete styles when available.

## Data Model

The UI now depends on lightweight lifecycle state for thinking items so scrollback stability can distinguish active reasoning from completed thoughts.

The UI projection consumes existing agent types:

- `Session`
- `Turn`
- `UserTurn`
- `AssistantTurn`
- `Item::Response`
- `Item::Thinking`
- `Item::Tool`
- `ThinkingItemStatus`
- `ToolItemStatus`

The UI introduces projection-only types:

- `RenderBlock`
- `UserBlock`
- `ItemCard`
- `AnswerBlock`
- `ItemKind`
- `BadgeRender`
- `RenderedContentBlock`
- `RenderedPreLine`

These projection types are not persisted and are not provider-facing.

## API Design

No external API changes.

Internal interface target:

```rust
fn project_session_blocks(session: &Session) -> RenderedBlocks;

fn render_blocks_to_lines(
    blocks: &RenderedBlocks,
    theme: &UiTheme,
    width: u16,
) -> RenderedSession;
```

The existing commit-plan interface should continue to operate on rendered lines and stable line counts.

## Theme Design

Extend `UiTheme` with semantic roles rather than hard-coding colors in render functions.

Initial roles:

- user block background, accent, and text
- answer text
- item card prefix, body text, and subtle accents
- thinking accent
- shell, search, read, and edit accents
- badge ok, warn, bad, info, and edit
- pre block text
- diff add, delete, and context
- muted and subtle text

The configured themes `default`, `catppuccin`, `dracula`, `gruvbox`, and `solarized` receive values for all new roles.

## Testing Strategy

Projection tests:
- User turns produce user blocks.
- Assistant response items produce answer blocks.
- Thinking and tool items produce item cards.
- Tool and thinking item card bodies truncate after five lines with a hidden-line marker.
- Streaming assistant response lines remain unstable.
- Finalized and interrupted assistant lines become stable.

Render tests:
- User block rendering uses `> `-prefixed foreground-only styling.
- Assistant rendering uses full-width background bands with inset content and top/bottom padding.
- Item card headers include title, summary, and status badge text.
- Pre blocks preserve line order.
- Diff lines receive add and delete styles.
- Stream section lines match the lines later committed to native scrollback.
- Width wrapping does not break scrollback line accounting.

Model integration tests:
- Snapshot handling still updates the stream.
- Stable rendered lines still commit to native scrollback.
- Composer and status remain live-only viewport chrome and do not commit to native scrollback.

## Trade-offs

Approach 1 wins because it preserves Miso's existing architecture while adding the missing semantic layer.

Rejected approach: many tui-realm components.
- Better future interactivity.
- Too much component lifecycle and layout complexity for v1.

Rejected approach: bypass StreamView with custom Ratatui stream rendering.
- Faster short-term path.
- Splits rendering architecture and makes future tui-realm integration harder.

Known limitation:
- The UI can only render rich item cards when the `Session` contains rich items. Current live provider flow mostly contains user text and assistant response text.

## Implementation Notes

- `Model` now uses `render_session_lines_with_style(session, theme, width)` so the live stream and native scrollback share the same theme-aware, width-aware rendered line shape.
- The older `render_session_lines(session)` entrypoint remains as a compatibility wrapper that delegates to the styled renderer with default theme and unbounded width for width-agnostic callers and tests.
- User blocks now render with a `> ` prefix, foreground-only styling, no colored background fill, and a one-column right wrap margin.
- Assistant item cards and answer prose now render as one-space inset content inside full-width assistant background bands, with one assistant-colored padding row above and below each assistant turn, one blank line between assistant items, one blank line between top-level turns, and a one-column right wrap margin for wrapped session text.
- The viewport now reserves a single blank spacer row between the stream section and composer without changing scrollback-rendered session lines.
- Consecutive assistant `ResponseItem`s now merge into a single `AnswerBlock`; intervening thinking or tool items still break prose blocks.
- `ThinkingItem`s now carry lifecycle state so completed thoughts can commit to native scrollback while active thinking remains unstable.
- Tool and thinking item headers normalize multiline input down to a bounded first-line preview.
- Tool and thinking truncation now counts hidden logical lines while avoiding full rendering of discarded content.
- Session wrapping and padding now use terminal display width rather than Unicode scalar count.

## Open Questions

None currently.
