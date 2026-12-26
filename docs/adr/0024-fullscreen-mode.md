# ADR-0024: Fullscreen Mode By Default

## Status

Accepted. Amends [ADR-0009](0009-native-scrollback-inline-viewport.md), [ADR-0007](0007-minimal-terminal-only-scope.md) and [ADR-0013](0013-lazy-typed-views-over-the-published-session.md). The design is in [`specs/2026-12-23-fullscreen-mode/design.md`](../specs/2026-12-23-fullscreen-mode/design.md).

## Context

Lines committed to Native Scrollback cannot be redrawn (ADR-0009), so a resize, a theme change or more tool detail never reaches them, and the renderer carries commit bookkeeping to live with that.

## Decision

- **Fullscreen Mode is the default.** Miso fills the alternate screen and scrolls the Transcript itself, so it can redraw any line. The keyboard reaches every feature.
- **The port.** Text layout, positions, the layout cache, selection, select mode, incremental find and the follow control are ported from [OpenAI Codex](https://github.com/openai/codex) at `af74524125` (Apache-2.0, `LICENSE-CODEX`, `NOTICE`). The algorithms were taken, not Codex's single view object, which ADR-0014 rules out.
- **Scrollback Mode stays for now.** `fullscreen = false` selects it. It is frozen, with bug fixes only, and temporary.
- **It is removed** after two minor releases with Fullscreen Mode as the default and no open bug that forces someone back to it. The removal is a breaking change, tracked as `miso-4ala`.

## Considered Options

- **Stay inline.** Rejected: committed lines can never be redrawn.
- **Keep both modes for good.** Rejected: every UI change would be built and tested twice.

## Consequences

- The terminal's own scrollback, search and selection no longer cover the conversation. In their place are PgUp and the wheel, find (F3), and selection by mouse or keyboard (Ctrl+Space). The terminal's selection still works with its bypass key.
- The conversation is not left in the terminal on exit. An exit summary names the command that reopens the Session, and `flush_on_exit = true` prints the transcript first.
- Fixes Codex makes later do not arrive by themselves.
