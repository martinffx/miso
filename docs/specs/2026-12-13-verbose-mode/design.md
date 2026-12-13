# Verbose Mode

## Problem
- The Stream Section is too noisy. Each tool call prints a header with raw JSON input, repeats that input in the body, and then shows up to 5 lines of output (10 for shell). A finished Subagent Run prints its last 3 response lines.
- This affects anyone using the TUI: the Agent's answers get lost among tool output.
- Today there is no way to hide it.

```
⏺ read({"path": "src/ui/realm/run/build.rs", "limit": 220})
  - {"path": "src/ui/realm/run/build.rs", "limit": 220}
    1: //! Putting a Runtime together...
    ... 217 lines hidden
```

## Scope
- **In scope:** by default each tool call is one header line that names its key argument, and the card has no body. A Delegated Result is one header line. Ctrl+O toggles Verbose Mode for the rest of the run, which shows today's bodies.
- **Out of scope:** a per-card expand, a persisted config setting or CLI flag, and spacing between cards. Lines already in Native Scrollback are never redrawn.

## User Stories
- US-1 (must): As a user, I want each tool call on one line, so that I can follow the Agent without reading its tool output.
  - Given Quiet (the default), when a `read` of `src/ui/realm/run/build.rs` completes, then the Stream Section shows exactly `⏺ read(src/ui/realm/run/build.rs)` and nothing under it.
  - Given Quiet, when a call fails, is denied, is interrupted or is a running shell, then still only the header line shows; its badge colour carries the status.
  - Given Quiet, when `spawn_agent` is called with agent `general` and description `Scout diff for code review`, then the header is `⏺ general(Scout diff for code review)`.
- US-2 (must): As a user, I want a finished Subagent Run to be one line, so that delegated work does not flood the Stream Section.
  - Given Quiet, when a Delegated Result is shown, then only its header shows, e.g. `⏺ general  Triage diff for code review · completed`.
- US-3 (must): As a user, I want Ctrl+O to show full tool detail, so that I can see what a call did when I need to.
  - Given Quiet, when I press Ctrl+O, then the live tail and every line committed after that show today's bodies under the same headers.
  - Given Verbose Mode, when I press Ctrl+O, then it is Quiet again.
  - When I toggle, no line is inserted into Native Scrollback twice and none is skipped.

## Constraints
- Layering (ADR-0008): only the UI changes. The Session, the Agent and the protocol don't.
- Stores and frame steps (ADR-0013, ADR-0014): Verbosity is a UI Store fact, changed by dispatching an action. The Stream Section re-plans only when its inputs move.
- Scrollback is append-only: a toggle cannot change lines that are already committed.
- Files stay under 1000 lines (`make lint`).

## Context
- `src/ui/views/projection/item.rs` projects each Item to an ItemCard (`title`, `summary`, `badge`, `body`). Non-shell tools put `tool.input` and `tool.model_output()` in the body. Shell uses `shell_body` (live output plus an exit summary). Skill and question cards have their own bodies.
- `src/ui/views/projection/render.rs` draws `⏺ title(summary)`, where `summarize_tool_input` takes the first line of the summary truncated to 80 columns, then up to 5 or 10 body lines and a `... N lines hidden` note.
- `src/ui/views/agent_header.rs::final_lines` draws a Delegated Result as its header plus the last 3 non-blank response lines. It is called from `projection/commit.rs` for `Turn::DelegatedResult`.
- `src/ui/views/stream_section.rs::StreamSection::sync` renders through `render_session_cached`, which keeps a per-turn `TurnRenderCache` keyed by width and theme, and commits stable lines. On a width change it re-measures the committed prefix by its logical `CommitBoundary` (`committed_prefix_line_count`), so scrollback is neither duplicated nor dropped. A Verbosity change has the same effect on line counts and reuses that path.
- Ctrl+T (`checklist_expanded`) is the model for a session-only UI toggle. The Composer handles the key and dispatches `UiAction::ToggleChecklist` to the UI Store. Ctrl+O is unused.

### Research

| Concern | Existing solution | Decision | Current requirement |
|---|---|---|---|
| Session-only UI toggle | `UiState.checklist_expanded`, `UiAction::ToggleChecklist`, Ctrl+T in Composer | reuse | Ctrl+O toggles Verbosity (US-3) |
| Verbosity state | none | new | US-1, US-3 |
| Header summary | `summarize_tool_input` (first line of raw input) | modify | Header names the key argument (US-1) |
| Per-tool input parsing | `SkillFields`, `QuestionPayload` in `item.rs` | reuse (pattern) | Key argument per tool (US-1) |
| Card body | ItemCard `body`, built in `item.rs` | modify | Empty in Quiet (US-1) |
| Delegated Result lines | `agent_header::final_lines` | modify | Header only in Quiet (US-2) |
| Re-plan on input change | `Memo`, `TurnRenderCache::reset_for` | modify | Re-plan on toggle (US-3) |
| Scrollback consistency on a re-measure | `CommittedBoundary` + `committed_prefix_line_count` (width) | modify | No duplicated or dropped lines on toggle (US-3) |
| Child inspector render | `inspector.rs` → `render_session_cached` | modify | Same Verbosity in the inspector |
| Running Agent Block tail | `agent_blocks.rs` (`TAIL_ROWS`) | modify | Always rendered Quiet: shows the child's recent call headers (user decision) |

## Architecture
- **Verbosity** (`Quiet | Verbose`, default `Quiet`) is a value in the UI Store. It is read by a selector and changed only by `UiAction::ToggleVerbosity`. An enum rather than a `bool`, because it is threaded through many render signatures where a bare `bool` would be unreadable.
- **Input:** the Composer's key handler maps Ctrl+O to `ToggleVerbosity`, next to Ctrl+T. Like Ctrl+T, it works only while the Composer has the keys.
- **Projection (pure):** `item.rs` takes Verbosity.
  - **Header (both modes)**: `title(key argument)`. The tool input is parsed once per card, following the `SkillFields` pattern:

    | Tool | Title | Key argument |
    |---|---|---|
    | read / write / edit | tool name | `path` |
    | shell | `shell` | command (unchanged) |
    | spawn_agent | `agent` (default `general`) | `description` |
    | stop_agent | `stop_agent` | `agent_id` |
    | skill | unchanged (`Skill name(args)`) | |
    | todo | unchanged (result summary) | |
    | question | `question` | first question text |
    | other | tool name | today's first line of the input (serde_json keys are unordered, and the only Other tools have their own rows) |

  - **Body**: empty in Quiet for every tool, skill and question card. Verbose builds today's body unchanged. Thinking cards are already one line and don't change.
  - `agent_header::final_lines` takes Verbosity: in Quiet it returns only the header.
- **Repeated calls:** in Quiet, a run of identical calls is one line, `⏺ edit(src/ui/store/ui.rs) ×4`. A run is consecutive tool cards of one Assistant Turn with the same title and summary; Thinking, Answer, question and skill blocks break it. The projection stays Verbosity-free: `ItemCard.repeat` is `Single`, `Folded` (an identical card follows) or `Last { count, tone }`, computed in `projection/runs.rs`, and the tone is the worst status in the run. `render_item_card` draws a Folded card as nothing and a Last card as its header with the count; Verbose ignores `repeat`. A Folded card still records its `CommitBoundary` (zero lines), so both modes name the same blocks. While a turn streams, a trailing tool card is never stable, in either mode, because an identical call can still extend its run. A Folded card is stable only when its run's last card is, so a run still growing is wholly live in both modes and a toggle mid-run neither drops nor repeats its first call.
- **Stream Section (stateful, owns scrollback):** `SyncInputs` and `Memo` carry Verbosity. `CommittedBoundary` records the width **and** Verbosity it was measured at, and a change in either re-measures the committed cursor through `committed_prefix_line_count`. `TurnRenderCache::reset_for` resets when Verbosity changes.
- **Other render callers:** `UiStore::commit`/`flush_stable` and the inspector pass the UI Store's Verbosity. Agent Blocks always use Quiet, so a running child's tail shows its recent call headers.
- **Test surfaces:** the projection (Session in, rendered lines out), `StreamSection::sync` (Session and inputs in, inserted lines out), the UI Store reducer, and the Composer's key handling.

| Existing module | What it gains |
|---|---|
| `ui/store/ui.rs` | `verbosity` field, action, selector |
| `ui/realm/components/composer.rs` | Ctrl+O mapping |
| `ui/views/projection/item.rs` | key-argument headers, Verbosity-gated bodies |
| `ui/views/projection/commit.rs` | Verbosity parameter, cache key |
| `ui/views/stream_section.rs` | Verbosity in inputs, memo and boundary |
| `ui/views/agent_header.rs` | Verbosity-gated response tail |
| `ui/views/inspector.rs` | passes Verbosity |

## API Design
No external API, protocol or Command changes: this is UI-only. The internal contracts that change are `SyncInputs` (gains `verbosity`), `render_session_cached`/`committed_prefix_line_count`/`final_lines` (gain a `Verbosity` parameter) and `UiAction` (gains `ToggleVerbosity`).

## Data Model
No Session, Session Log or config changes. Verbosity lives in memory for the run and starts as Quiet.

## Trade-offs
- **Header-only Quiet vs. keeping errors or diffs:** the user chose strictly one line. A failed call shows only through its badge colour; Ctrl+O reveals the detail.
- **Toggle applies forward only:** committed scrollback can't be redrawn, so lines committed before a toggle keep the mode they were drawn in. This is the same limitation as a resize.
- **Session-only, not config:** a keybinding is enough for the first version. A persisted default can follow if it's asked for.
- **Agent Blocks always Quiet:** their running tail shows the child's recent call headers rather than output lines; Ctrl+O does not affect them.

## Open Questions
None.

## Terminology
- **Verbose Mode**: the run-wide UI state in which ItemCards and Delegated Results show their bodies; its opposite is Quiet, the default. To be added to `src/ui/CONTEXT.md` at implementation, with **ItemCard** updated to "header line; body only in Verbose Mode".
