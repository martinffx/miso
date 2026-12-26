# Fullscreen Mode

## Problem

Miso draws inline and commits finished lines to Native Scrollback (ADR-0009). Committed lines can't be redrawn, so a resize, a theme change or Ctrl+O never reaches them, and the renderer carries commit bookkeeping to support it. This affects everyone who uses the terminal UI. Today they rely on the terminal's own scrolling, search and selection.

## Scope

**In scope**
- Fullscreen Mode as the default, with Miso doing its own scrolling, selection, copy and find.
- Scrollback Mode, today's inline path, as an opt-out. It is frozen: bug fixes only, and removed after two minor releases with fullscreen as the default and no open bug that forces someone back to it.
- An exit summary, and an optional exit flush.

**Out of scope**
- One-shot use (`miso -p`, piping): it is a Client without a UI and gets its own spec.
- Codex's sticky prompt header and collapsed turns.
- Any other Codex feature in the "Left out" column under Architecture.

## Constraints

- The UI rules of ADR-0008, 0012, 0013 and 0014, and the 1000-line file limit.
- Every feature is reachable from the keyboard (ADR-0007).
- Ported code follows Apache-2.0 terms (see Licence).

## User stories (all must)

1. **Fullscreen by default.** With no config, Miso opens on the alternate screen with the transcript filling the rows above the Composer. Quitting restores the shell as it was and prints the exit summary (story 8).
2. **Scrolling.** The view follows new output. Wheel or PgUp holds the text in place while output continues; a `↓ Back to bottom` control shows, and says `New activity` when output arrived. Clicking it, Esc, or reaching the end follows again; a view that Enter in find left (story 5) does not follow for showing the end, only for scrolling down to it. A resize keeps the same text at the top. The main view keeps its place while you visit a Subagent's; a Subagent's view opens at the newest output. Switching views closes find and selection.
3. **Mouse selection.** Drag selects text, double-click a word, triple-click a line; dragging past an edge scrolls. Release copies, then the highlight clears and the Mode Line confirms it; if the copy fails, the highlight stays and the Mode Line says why. Copied text has no gutter, padding or soft-wrap breaks. Streaming doesn't change what is selected.
4. **Keyboard selection.** Ctrl+Space starts a cursor in the transcript; arrows, Home, End, PgUp and PgDn move it, Space sets the mark, Enter copies and leaves, Esc leaves.
5. **Find.** F3 opens a query over the text as drawn at the current Verbosity, ignoring case. Matches span soft wraps. Ctrl+N and Ctrl+P move between them. Enter closes find and stays at the match, with the control shown, until followed again (Esc, clicking it, scrolling down to the end or sending a message); Esc closes it and returns to where you were.
6. **Scrollback mode.** `fullscreen = false` behaves exactly as Miso does today.
7. **Exit flush.** With `flush_on_exit = true`, quitting fullscreen prints the root transcript once to the terminal at the current Verbosity.
8. **Exit summary.** Quitting fullscreen prints the Miso logo, the command that reopens the Session, and its token usage:

   ```text
   ███╗   ███╗██╗███████╗ ██████╗
   ...
   ╚═╝     ╚═╝╚═╝╚══════╝ ╚═════╝

   Resume    miso --resume 123e4567-e89b-12d3-a456-426614174000
   Usage     ↑27.5k ↓200 · ⟳45.5k · $0.42
   ```

   - Usage is the Session's total, including subagents, in the Status Bar's format. The line is left out when there is none, and the cost when it is unknown.
   - A Session with no turns can't be reopened, so nothing prints. A forced exit (`hard_exit`) prints nothing either.
   - With `flush_on_exit` on, the summary follows the transcript.
   - Scrollback mode keeps today's plain resume hint, since its banner is already on screen.

## Settings

| `miso.toml` key | Default | Applies |
|---|---|---|
| `fullscreen` | `true` | on restart (as Codex does; the mode never changes mid-run) |
| `flush_on_exit` | `false` | at quit; ignored in scrollback mode |

Both appear in `/config` → General and follow the `auto_approval` wiring: `src/config.rs`, `config/settings.rs`, `config/edit.rs`, `config_prompt.rs`. `SavedDefaults` gets serde defaults so an older Daemon's state still parses (`fullscreen` must default to `true` there). No CLI flag or env var.

## Context

The reference implementation is Codex, `codex-rs/tui/src/transcript_view*` (read at commit `af74524125`). The Agent Inspector already draws a fullscreen transcript that follows output, holds its place and scrolls with PgUp and PgDn.

### Research

| Concern | Existing solution | Decision |
|---|---|---|
| Alternate screen, resize | `set_inspection`, `realm/terminal.rs` | modify |
| Fullscreen transcript with follow/hold | `AgentInspector`, `InspectorState`, `InspectorView` | modify: becomes the shared Transcript component |
| Per-turn render cache | `TurnRenderCache`, `projection/commit.rs` | reuse in scrollback mode |
| Wrapping | `projection/render.rs` returns wrapped rows; the source is lost | modify: emit logical lines, then wrap |
| Scrollback commit and flush | `StreamSection`, `insert_history` | reuse |
| Frozen view during selection | Session is persistent (`imbl`, ADR-0011) | reuse: a snapshot is an O(1) Session clone plus pinned layouts |
| Exit summary | `resume_hint` in `app/remote.rs`, logo in `views/banner.rs`, `usage_with_running_subagents`, `format_tokens`, `format_cost` | modify: combine them |
| Key bindings | `src/keymap/action.rs` | modify: find and select actions |
| Mouse events | tuirealm `Event::Mouse`; nothing in Miso handles it | new |
| Clipboard | none (`base64` is already a dependency) | new: `arboard` plus OSC 52 |
| Position, selection, find | none; Codex has them | new (ported) |

## Architecture

**What is ported, and what isn't.** Codex's view is written over its `HistoryCell` trait; Miso's entries are Session Turns. The port takes Codex's algorithms, not its structure: its single `TranscriptView` owns layout, input, search and feedback together, which ADR-0014 rules out here.

| Ported from Codex | Left out |
|---|---|
| Text layout with source offsets (`text.rs`, `text_logical.rs`, `text_tabs.rs`) | Images, links, bidi, dots, documents, disclosure |
| Anchors, snapshots, layout cache | History pagination (Miso holds the whole Session) |
| Selection, click units, select mode and motions | Table and Markdown-aware copy: Miso draws answers as plain paragraphs and preformatted blocks, so a selection is already the source text |
| Incremental find | Vim keys, block marks, semantic copy mode |
| Follow control, wheel handling | Hover, right-click, X11 primary selection, WSL clipboard, scroll-speed settings |

**How it fits the UI framework** (ADR-0008, 0012, 0013, 0014)

| Codex | Miso |
|---|---|
| `TranscriptView`, one stateful object | A tuirealm `Transcript` component, mounted like the others, that selects typed props in `view` |
| Position and selection fields | Position lives in the UI Store's transcript slice, because the Composer and the reset step need it too. The selection snapshot is the component's local state; the slice holds only whether a selection exists. A draw clamps what it shows and writes nothing to a store |
| Find and select mode flags | UI Store facts changed by `UiAction`, because the Screen and layout read them |
| Layout cache with its own invalidation | `Memo` keyed by `Same` props, with a per-turn cache as `TurnRenderCache` has |
| Snapshot of history cells | A `Session` clone |
| `ViewAction` returned to the app | The component dispatches to a store; `UiMsg` stays `Tick` only |
| Redraw requests, `Instant::now()` | The 16 ms frame Tick and the injected `Clock` (double-click timing) |
| Async copy completion | `begin_frame` drains the clipboard worker's results into a `UiAction` |

No new framework, event loop or terminal wrapper, and nothing below the UI changes except config.

**Modules**
- `src/ui/views/projection/`: blocks render to `LogicalLine` (styled source text, first and continuation prefix, word or character wrap, fill style). `render_blocks_to_lines` wraps those, so scrollback output stays byte-identical.
- `src/ui/views/transcript/` (new, pure): `text`, `position`, `snapshot`, `cache`, `selection`, `select_mode`, `search`. Input: Session, theme, width, Verbosity. Output: rows, hit tests, copied text. Each file under 1000 lines.
- `src/ui/realm/components/transcript.rs` (new): one component for the root and a Viewed Subagent. It reads the Position from the UI Store's transcript slice, owns the selection snapshot and find matches, and replaces `inspector.rs`. The startup banner is the root's first entry.
- `src/ui/realm/clipboard.rs` (new): copies on a worker thread so a slow clipboard can't stall a frame. Native first; also OSC 52 over SSH and in tmux, capped at 100 kB as in Codex. A `Clipboard` trait is the test seam. The Mode Line reports copied, sent to terminal, or failed.
- `src/ui/realm/terminal.rs`: `set_inspection` becomes a launch-time mode, `Scrollback` (today's behaviour) or `Fullscreen` (alternate screen for the whole run). It is already 824 lines, so the inline viewport code moves to `terminal/inline.rs`.
- `src/ui/realm/run.rs`: in fullscreen it skips `commit_stream_section`.
- `src/ui/realm/layout.rs`: in fullscreen the stream takes every spare row; the gap row above the Composer holds the follow control.

**Mouse.** Enable modes 1000, 1002 and 1006 directly. crossterm's `EnableMouseCapture` also turns on 1003, which reports every pointer move and would flood the one-event-at-a-time loop. Capture is on only in fullscreen mode.

**Who gets the keys**
- Find and select mode are UI Store facts; the Screen derives a new `Keys::Transcript` from them. Prompts and Modals still outrank it.
- With only a mouse selection the Composer keeps the keyboard. Esc clears the selection; any other input clears it and is handled as usual. The Composer checks first, as it does with `agent_list_key`, and asks the Transcript to clear through a UI Store request, as it does with the pickers.
- Ctrl+C is never a copy key: it always does what it does today, including in find and keyboard selection. Enter copies in keyboard selection.
- Esc acts on the first that applies: find or select mode, selection, scrolled-up view, then what it does today: return to main from a Subagent's view, or interrupt. As in Codex, while scrolled up, the first Esc returns to the bottom instead of interrupting. Ctrl+C interrupts at once.
- In scrollback mode the Transcript draws only a Subagent's view, with today's keys: no mouse, find or selection, and Esc goes straight to main.
- New rebindable actions: `transcript.find` (F3) and `transcript.select` (Ctrl+Space). PgUp and PgDn stay fixed.

**Leaving**
- Every exit path must release the mouse and the alternate screen: normal quit, `Drop`, and `hard_exit` through `restore_terminal_modes`.
- The exit flush writes the transcript to stdout as ordinary lines once the terminal is restored. It does not use `insert_history` or any other scrollback-mode code, so it survives that mode's removal. `hard_exit` never flushes.
- The exit summary prints from `app/remote.rs`, where the resume hint does now, once the terminal is restored. `MisoUi::run` returns the Session's id and usage instead of the id alone. `views/exit_summary.rs` (new, pure) builds the lines, and `banner.rs` shares its logo.

## API and data

No Session, Session Log or Command changes. The Daemon's published config gains the two settings.

## Licence

Codex is Apache-2.0 and Miso is MIT. Ported files carry a "derived from OpenAI Codex, modified" header, and the repo gains Codex's licence text and NOTICE.

## Delivery: stacked PRs

Each PR is based on the one before it and merged by rebase, bottom first. Every commit builds and passes `make lint` and `make test`.

| PR | Commits |
|---|---|
| 1. Groundwork | `refactor(ui)`: projection emits logical lines, then wraps them, output unchanged. `refactor(ui)`: inline viewport moves to `terminal/inline.rs`. |
| 2. Transcript | `feat(ui)`: text layout and positions (pure views), with the Codex licence and NOTICE, and the `Transcript` component that replaces the Agent Inspector. |
| 3. Fullscreen, opt-in | `feat(config)`: the `fullscreen` setting, `false` for now. `feat(ui)`: fullscreen root view, keyboard scrolling, follow control. `feat(ui)`: mouse capture and wheel. `feat(ui)`: exit summary. |
| 4. Selection | `feat(ui)`: clipboard worker and mouse selection, copy on release. `feat(ui)`: keyboard selection. |
| 5. Find | `feat(ui)`: find. |
| 6. Default | `feat(ui)`: `flush_on_exit`. `feat(ui)`: fullscreen becomes the default, with ADR-0024 and a `bd` issue to remove scrollback mode. |

The default flips last, so nothing merged to `main` leaves the default mode half-built. It is a minor version: no config stops working. The later removal of scrollback mode is the breaking change.

The Storybook mock (`design/storybook/`) changes in the same commit as the UI it mirrors, following the porting steps in its README: the Transcript (following, held, new activity, selection, find), the Mode Line's copy results, the exit summary, the two settings and fullscreen screens. Gaps in the mock that this feature doesn't touch stay out of scope.

Docs land with the commit they describe: `src/ui/CONTEXT.md` terms (below), `docs/ui-architecture.md`, `docs/usage.md` and `AGENTS.md`. ADR-0024 amends ADR-0009 and ADR-0007.

**Glossary** (`src/ui/CONTEXT.md`)
- **Transcript**: the scrollable view of the Viewed Agent's whole Session Projection. It leaves the Avoid lists of Viewport and Stream Section, and stays an Avoid word for the Session and Session Log.
- **Fullscreen Mode**: the UI fills the terminal's alternate screen and Miso scrolls the Transcript itself.
- **Scrollback Mode**: the UI is a Viewport at the bottom, and finished lines go to Native Scrollback. Stream Section and Committed Line Cursor exist only here.
- The operational rules for Esc in a child's view and for following output change to match the stories above.

## Trade-offs

- The port is the largest option considered. The table above is the limit on it: anything in the right-hand column needs a new request.
- Two display modes means testing both. Scrollback mode is frozen to limit that; ADR-0024 records that it is temporary and what triggers its removal.
- In fullscreen the terminal's own search and scrollback don't cover the conversation. Native selection still works with the terminal's bypass key (Shift in most, Option in iTerm2).
- Later Codex fixes won't merge automatically.

## Verification (for the implementation)

- **Projection:** scrollback output identical before and after PR 1; existing scrollback tests pass unmodified.
- **Transcript, pure:** Session in, rows and copied text out. Cover wide characters, tabs, soft wraps, resize, selection held during streaming, and find across a wrap.
- **`UiHarness` flows:** follow and hold, Esc order, prompts outranking find, switching Subagents, both modes, `/clear`.
- **Terminal:** byte-level tests that each exit path releases the mouse and alternate screen, and that the flush prints every line once.
- **Exit summary:** with and without usage, unknown cost, a Session with no turns, and scrollback mode unchanged.
- **By hand:** `make run` in Ghostty, iTerm2, tmux and over SSH: wheel, drag, copy and paste, resize while streaming, quit with the flush on and off, `kill` once and twice.
- **Component tests** follow the existing form: injected stores and a frozen clock in, buffer text and store state out.
- `make lint` and `make test` on every commit.
- Storybook: `bun run typecheck` and `bun run build-storybook` in every PR that changes the mock.

## Open questions

None blocking.
