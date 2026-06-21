# Thinking Indicator Refresh

Status: implemented

## Problem

Miso had separate surfaces for live assistant activity and durable Session history, but thinking UI was not visually consistent across them.

The live status used a generic ASCII spinner while the assistant turn streamed. Durable `ThinkingItem`s rendered as ordinary `ItemCard`s titled `thinking`, using the same `> ` item-card prefix as other assistant activity. That made thinking less distinct from tools and did not match the desired visual language.

The desired direction was a shared Braille-spinner vocabulary everywhere thinking appears: animated while live, static once rendered into history/native scrollback.

## Scope

**In scope:**

- Replace the live streaming status spinner with the selected Braille spinner cycle.
- Introduce a small UI-only thinking indicator helper shared by live status and history rendering.
- Render live thinking/status with a `Thought:` label.
- Render durable `ThinkingItem` history with a static `+ Thought:` marker.
- Store `started_at` and `ended_at` timestamps on `ThinkingItem` so elapsed duration can be derived for history.
- Preserve existing `ThinkingItem` styling, stability, and native scrollback behavior.
- Preserve existing tool item rendering and user block rendering.
- Update focused model and projection tests.

**Out of scope:**

- Provider-level thinking-token event support.
- Agent loop support for streaming thinking deltas.
- Persistence or Session Store changes.
- New theme configuration.
- New user settings for spinner selection.
- Composer simplification.

## User Stories

**US-1: See live thinking as a Braille activity indicator**

As a user, I want live assistant thinking to use the selected Braille spinner, so that active thinking is visually distinct from normal text and tool output.

Given the assistant turn is streaming, when the UI refreshes on tick, then the live status uses the next Braille spinner frame and the `Thought:` label.

Priority: must.

**US-2: See historical thinking with stable visual language**

As a user, I want completed thinking items in session history to use the same visual vocabulary, so that scrollback remains recognizable after animation stops.

Given a completed `ThinkingItem`, when the UI renders the Session Projection, then the item renders as `+ Thought: {text}` with elapsed duration when timestamps are available.

Priority: must.

**US-3: Preserve terminal scrollback truthfulness**

As a user, I want native scrollback to contain stable text rather than animation frames, so that past output remains deterministic and copyable.

Given a thinking item has been rendered into history/native scrollback, when I inspect it later, then it uses the static `+ Thought:` marker rather than changing animation frames.

Priority: must.

## Constraints

- The Agent owns the canonical `Session`.
- The UI renders a `Session Projection`; thinking indicator formatting is UI-only.
- Native scrollback cannot animate and must receive stable rendered lines.
- Existing live providers do not emit normalized thinking-token events.
- Current `ProviderEvent` only supports `TextDelta`, `Done`, and `Error`.
- Existing `ThinkingItem`s are durable assistant `Item`s with `Running` or `Completed` status.
- Existing theme role `thinking_accent` continues to style thinking markers.

## Context

Current live status path:

- `src/ui/realm/model.rs` builds status text in `status_text`.
- Streaming status previously used a local ASCII spinner: `["-", "\\", "|", "/"]`.
- `status_tick` advances only while `TurnSummary::Streaming`.
- Existing tests verified the spinner advanced while streaming.

Current history rendering path:

- `src/agent/types.rs` defines `Item::Thinking(ThinkingItem)`.
- `ThinkingItem` stores `id`, `text`, and `ThinkingItemStatus`.
- `src/ui/realm/projection.rs` projects non-empty thinking items into `ItemCard`s.
- Thinking item cards previously used `ItemKind::Thinking` and title `"thinking"`.
- `render_item_card` previously formatted headers as `" > {title}"`, so thinking history appeared as `" > thinking"`.

Selected spinner:

```rust
["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"]
```

Target live shape:

```text
⠋ Thought: Working...
```

Target history shape:

```text
+ Thought: Determining the next steps · 3.3s
```

## Architecture

Use Approach B: Shared Thinking Indicator Renderer.

The functional core is a tiny UI-only formatting helper. It hides the spinner vocabulary and label formatting behind a small interface used by both live status and session projection.

Module location:

```text
src/ui/realm/thinking_indicator.rs
```

Interface:

```rust
pub(crate) const THINKING_SPINNER_FRAMES: [&str; 10];

pub(crate) fn thinking_spinner_frame(tick: usize) -> &'static str;
pub(crate) fn live_thinking_status(tick: usize) -> String;
pub(crate) fn history_thinking_title(
    text: &str,
    started_at: Option<SystemTime>,
    ended_at: Option<SystemTime>,
) -> String;
```

The helper earns its seam because two existing callers need identical thinking vocabulary:

- `Model::status_text` for live streaming status.
- `project_assistant_item_block` for durable `ThinkingItem` history.

The effectful edge remains unchanged:

- The model still responds to ticks.
- The terminal bridge still draws frames and inserts native history.
- The Agent and Provider do not change.

## UI Rendering Design

Live status:

- `TurnSummary::Streaming` calls `live_thinking_status(self.status_tick)`.
- `status_tick` continues advancing only while streaming.
- Live shape:

```text
⠋ Thought: Working...
```

- Live status remains viewport-only and does not enter native scrollback.

History/native scrollback:

- Finalized `ThinkingItem`s render with the static plus marker.
- Final shape with elapsed duration:

```text
+ Thought: Determining the next steps · 3.3s
```

- The `+` marker means the thought is complete and safe in scrollback.
- Running thinking items must not be committed to native scrollback until complete.
- If `started_at` and `ended_at` are both present, duration is derived and formatted as `{seconds:.1}s`.
- If either timestamp is missing, the duration suffix is omitted.

Thinking content:

- `ThinkingItem.text` is treated as the thought summary and rendered in the history title.
- Multi-line `text` values preserve their newlines and wrap at stream width.
- No separate item-card body is rendered for thinking items in this slice.

## API Design

No external API changes.

Internal helper API:

```rust
pub(crate) fn thinking_spinner_frame(tick: usize) -> &'static str;
pub(crate) fn live_thinking_status(tick: usize) -> String;
pub(crate) fn history_thinking_title(
    text: &str,
    started_at: Option<SystemTime>,
    ended_at: Option<SystemTime>,
) -> String;
```

No CLI, Provider, Agent command, or Session APIs change.

## Data Model

`ThinkingItem` gains lifecycle timestamps:

```rust
pub struct ThinkingItem {
    pub(crate) id: ItemId,
    pub(crate) text: String,
    pub(crate) status: ThinkingItemStatus,
    pub(crate) started_at: Option<SystemTime>,
    pub(crate) ended_at: Option<SystemTime>,
}
```

A constructor is provided for tests and future Agent event handling:

```rust
impl ThinkingItem {
    pub(crate) fn new(text: impl Into<String>, status: ThinkingItemStatus) -> Self;
}
```

No persistence format changes are required because sessions are not yet durable.

## Trade-offs

Approach B is preferred over a direct inline spinner swap because it avoids duplicating the spinner frames and `Thought:` label between live status and history rendering.

Approach B is preferred over full thinking event support because providers do not yet emit normalized thinking events. Adding provider events, Agent mutation, timing metadata, and live thinking-token projection would be a separate feature.

`started_at`/`ended_at` timestamps were chosen over storing a derived `elapsed` duration because timestamps preserve more lifecycle information and avoid duplicating derived state.

## Implementation Notes

- Added `src/ui/realm/thinking_indicator.rs` with the shared spinner, live status, and history title helpers.
- Added `mod thinking_indicator;` to `src/ui/realm/mod.rs`.
- Updated `src/agent/types.rs` `ThinkingItem` to include `started_at` and `ended_at`.
- Updated `src/ui/realm/model.rs` `status_text` to use `live_thinking_status` instead of the local ASCII spinner.
- Updated `src/ui/realm/projection.rs` to build thinking history titles with `history_thinking_title` and to render thinking item cards as header-only lines with the `+ Thought:` marker.
- Updated `src/agent/projection.rs` and UI tests to use `ThinkingItem::new`.
- Updated model and projection tests to expect the new `Thought:` label and `+ Thought:` marker.

## Testing Strategy

Model tests:

- Streaming status uses the Braille spinner and `Thought:` label.
- Streaming status advances through different Braille frames on tick.
- Non-streaming idle status remains empty.
- Interrupted and error statuses remain unchanged.

Thinking indicator helper tests:

- `thinking_spinner_frame(0)` returns `⠋`.
- Tick values wrap around the full ten-frame cycle.
- `live_thinking_status(0)` returns `⠋ Thought: Working...`.
- `history_thinking_title` returns `+ Thought: {text}` without timestamps.
- `history_thinking_title` appends ` · {duration}` when both timestamps are present.
- `history_thinking_title` omits duration when timestamps are missing.

Projection tests:

- `ThinkingItem`s still produce `ItemCard`s with `ItemKind::Thinking`.
- Thinking item title changes from `thinking` to `+ Thought: {text}`.
- Thinking text wraps in the history title.
- Completed thinking items still contribute stable rendered lines while the assistant turn streams.
- Running thinking items remain unstable while the assistant turn streams.

Quality gates:

- `cargo fmt --check` passes.
- `cargo check` passes.
- `cargo test` passes.

## Open Questions

None.
