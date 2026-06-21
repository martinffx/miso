# Composer Activity Layout

Status: implemented

## Problem

The current viewport conflates generic assistant activity with durable thinking content. While an Assistant Turn streams, the UI renders `Thought: Working...` in the bottom status row even when no visible `ThinkingItem` exists. That makes generic loading look like durable thinking content and leaves no room for a distinct activity row.

The current Composer also uses a boxed textarea, but the desired shape is a lighter separator-framed input area with a first-line prompt and indented continuation lines.

## Scope

**In scope:**

- Separate generic assistant activity from durable `ThinkingItem` rendering.
- Add a viewport-only activity row above the `Composer` while an Assistant Turn is streaming.
- Change generic activity text to `Working...`.
- Keep the bottom `Status` row as a one-line meta-only surface.
- Render running `ThinkingItem`s with the existing Braille spinner prefix and completed `ThinkingItem`s with `+ Thought:`.
- Redesign the `Composer` from a boxed textarea to horizontal separators with a first-line `> ` prompt and indented continuation lines.
- Preserve existing composer editing, cursor, paste sanitization, and submit behavior.
- Update focused model, projection, and composer tests.

**Out of scope:**

- Two-line bottom meta status.
- New provider event types.
- New persisted session state.
- New theme configuration.
- Changes to tool item rendering unrelated to layout coupling.

## User Stories

**US-1: Distinguish loading from thinking**

As a user, I want generic assistant activity to be separate from durable thoughts, so that `Thought:` only appears when there is real thought content.

Given an Assistant Turn is streaming with no visible thinking content, when the viewport renders, then an activity row above the Composer shows `Working...` and the bottom status row does not show `Thought:`.

Priority: must.

**US-2: Keep live and completed thought markers distinct**

As a user, I want running thoughts and completed thoughts to use different markers, so that I can tell whether a visible thought is still changing.

Given a running `ThinkingItem`, when the Stream Section renders it, then the line starts with the live Braille spinner and `Thought:`. Given a completed `ThinkingItem`, when it renders, then the line starts with `+ Thought:`.

Priority: must.

**US-3: Use a lighter Composer shape**

As a user, I want the Composer to feel like an inline prompt instead of a boxed panel, so that it matches the desired terminal layout.

Given multi-line input, when the Composer renders, then the first line starts with `> ` and continuation lines align beneath the text with two leading spaces, bounded by horizontal separator lines above and below.

Priority: must.

## Constraints

- The Agent owns the canonical `Session`.
- The UI renders a `Session Projection`; generic loading is viewport-only UI state.
- `ThinkingItem` remains a durable `Item` inside an Assistant Turn.
- Native scrollback must not receive unstable mutable lines.
- The bottom `Status` row remains one line in this slice.
- Existing composer keybindings and submit behavior must be preserved.

## Context

- `src/ui/realm/model.rs` currently maps `TurnSummary::Streaming` to `live_thinking_status(self.status_tick)`, which produces `Thought: Working...`.
- `src/ui/realm/thinking_indicator.rs` already owns the Braille spinner cycle.
- `src/ui/realm/projection.rs` already renders completed thinking items with `+ Thought:`.
- `src/ui/realm/components/composer.rs` currently delegates view rendering directly to a bordered `tui_realm_textarea::TextArea`.
- Layout currently reserves rows for stream, spacer, composer, and bottom status only.

## Architecture

Use a small extension of the existing UI seams.

### Viewport Chrome

- Add a new `Activity` component id for the streaming-only activity row.
- The vertical layout becomes:
  - Stream Section
  - spacer row
  - activity row when streaming
  - Composer
  - one-line bottom Status

### Activity vs Status

- `Activity` is viewport-only assistant progress text.
- `Status` remains meta-only and may later carry context/model/git metadata.
- Interrupt and error state may still use `Status`.

### Thinking Rendering

- Running `ThinkingItem` lines use `{spinner} Thought: {text}`.
- Completed `ThinkingItem` lines use `+ Thought: {text}`.
- Running thinking lines remain unstable for scrollback commit.

### Composer Rendering

- Keep `TextArea` as the editing state engine.
- Stop using its built-in border chrome in the visible view.
- Render separator lines and prompt prefixes in the component `view()` method around the textarea state.
- First line uses `> `.
- Continuation lines use `  `.

## Trade-offs

- Keeping `TextArea` as the editing engine is preferred over replacing it because it preserves existing keybindings and state behavior with less risk.
- A separate `Activity` row is preferred over overloading `Status` because activity and metadata are different UI concepts.
- Conditional activity-row height is preferred over reserving a blank row because the user explicitly wants it streaming-only.

## Open Questions

- None for this slice.

## Implementation Notes

- Added a dedicated viewport `Activity` row above the Composer while `TurnSummary::Streaming` is active.
- Moved generic streaming text from `Status` to `Activity` and changed it to `Working...`.
- Kept the bottom `Status` row for interruption and error text only in this slice.
- Updated running `ThinkingItem` rendering to use the Braille spinner prefix and completed thinking rendering to keep `+ Thought:`.
- Changed the Composer view from boxed textarea chrome to custom separator rows with `> ` on the first line and two-space continuation indentation.
- Switched the Composer separators to solid box-drawing lines.
- Kept the Composer and assistant response/item surfaces on the plain terminal background instead of using filled backgrounds.
- Updated non-thinking Assistant Items to render with a `⏺` header marker and hanging-indented body lines.
- Updated the activity row to use the shared Braille spinner plus lowercase `working...`.
- Kept the existing `TextArea` editing engine, keybindings, cursor behavior, paste sanitization, and submit flow.
