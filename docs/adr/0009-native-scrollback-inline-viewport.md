# ADR-0009: Native Scrollback With An Inline Viewport

## Status

Superseded by [ADR-0024](0024-fullscreen-mode.md). Fullscreen Mode is the only mode: the inline Viewport, Native Scrollback and the Stream Section this ADR decided are removed, and Scrollback Mode never ships. The record below stands as the history of that design.

## Context

A terminal coding agent can draw its transcript two ways. A full-screen TUI takes over the alternate screen and owns every cell, which makes layout and redraw easy but hides the transcript from the terminal: no native scrollback, search, selection or copy, and the conversation vanishes on exit. An inline UI draws only a small live region at the bottom and lets the terminal keep everything above it. The design spec for the persistent viewport (`docs/specs/2026-06-13-dynamic-persistent-viewport-rendered-session/`) chose the second approach, and ADR-0007 names Claude Code's inline style as the reference. This ADR records the choice because it constrains all rendering code and a future contributor would reasonably expect a full-screen TUI.

## Decision

- **Live content lives in an inline Viewport.** Miso keeps one persistent terminal instance and grows or shrinks the Viewport as the Composer and live blocks change, rather than recreating it. The Composer and status sit at the bottom of the Viewport.
- **Stable content moves to Native Scrollback.** Once rendered lines are stable they are committed above the Viewport and belong to the terminal. Miso tracks how many Rendered Session Lines it has committed, and flushes the rest on exit so the transcript remains in the terminal after Miso quits.
- **The alternate screen is the one exception.** Inspecting a child Subagent Run enters the alternate screen (`set_inspection` in `crates/ui/app/src/realm/terminal.rs`) and returns to the root Viewport on exit. Root output produced meanwhile is held back and committed on return.
- The main chat view never uses the alternate screen by default.

## Consequences

The terminal owns history, so users get scrolling, search, selection, copy and multiplexer integration for free, and the transcript outlives the process.

Committed lines cannot be redrawn. Anything that might still change (streaming text, running Agent Blocks, tables that reflow) has to stay in the live Viewport until it is stable, and resizing the terminal cannot re-wrap what is already in scrollback. The renderer also carries bookkeeping that a full-screen UI would not need: committed line counts, viewport growth and shrink, and row preservation when the Viewport moves. The glossary terms Viewport, Native Scrollback and Rendered Session Lines in `crates/ui/CONTEXT.md` name these pieces.
