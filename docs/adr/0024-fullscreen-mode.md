# ADR-0024: Fullscreen Mode By Default

## Status

Accepted. Amends [ADR-0009](0009-native-scrollback-inline-viewport.md), [ADR-0007](0007-minimal-terminal-only-scope.md) and [ADR-0013](0013-lazy-typed-views-over-the-published-session.md). Supersedes ADR-0009: Scrollback Mode is removed and Fullscreen Mode is the only mode. The design is in [`specs/2026-12-23-fullscreen-mode/design.md`](../specs/2026-12-23-fullscreen-mode/design.md).

## Context

Lines committed to Native Scrollback cannot be redrawn (ADR-0009), so a resize, a theme change or more tool detail never reaches them, and the renderer carries commit bookkeeping to live with that.

## Decision

- **Fullscreen Mode is the default.** Miso fills the alternate screen and scrolls the Transcript itself, so it can redraw any line. The keyboard reaches every feature.
- **The port.** Text layout, positions, the layout cache, selection, select mode, incremental find and clipboard copy are ported from [OpenAI Codex](https://github.com/openai/codex) at `af74524125` (Apache-2.0, `LICENSE-CODEX`, `NOTICE`). The algorithms were taken, not Codex's single view object, which ADR-0014 rules out.
- **Scrollback Mode is removed**, so Fullscreen Mode is the only mode (see the 2026-12-27 amendment). `fullscreen = false` no longer selects anything: the key is gone, and setting it draws the same unknown-key warning as any other key Miso does not know. `flush_on_exit` stays, as it uses none of the removed machinery.

## Considered Options

- **Stay inline.** Rejected: committed lines can never be redrawn.
- **Keep both modes for good.** Rejected: every UI change would be built and tested twice.

## Consequences

- The terminal's own scrollback, search and selection no longer cover the conversation. In their place are PgUp and the wheel, find (F3), and selection by mouse or keyboard (Ctrl+Space). The terminal's selection still works with its bypass key.
- The conversation is not left in the terminal on exit. An exit summary names the command that reopens the Session, and `flush_on_exit = true` prints the transcript first.
- Fixes Codex makes later do not arrive by themselves.

## Amendment 2026-12-27: Scrollback Mode is removed

**Decision.** Scrollback Mode is removed before v1.0.0 is published, which was still a draft, so the removal is not a breaking change. This replaces the two-minor-releases rule above: Scrollback Mode never ships, and [ADR-0009](0009-native-scrollback-inline-viewport.md) is superseded.

**Why.** The inline path existed only as an opt-out for the default. Keeping it meant building and testing every UI change twice, for a mode that would ship and then have to be taken away again.

**What goes.** The inline Viewport and `terminal/inline.rs`, Native Scrollback and `insert_history`, the Stream Section and its commit step, the fullscreen setting, the `display_mode` checks, the Transcript's Enter path and the mode check on `MessageSent`, the plain resume hint, and the Scrollback variants in the Storybook mock.

**What stays.** Fullscreen Mode and everything it gained: the Transcript, its Position, mouse and keyboard selection, find, the exit summary and `flush_on_exit`, which uses none of the removed machinery. A `fullscreen` key left in `miso.toml` draws the standard unknown-key warning and is ignored.
