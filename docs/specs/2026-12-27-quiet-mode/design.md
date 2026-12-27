# Quiet Mode, starting Verbosity and click to open

Builds on [Verbose Mode](../2026-12-13-verbose-mode/design.md). What that spec calls Quiet is called **normal** here; **quiet** is a new, quieter level.

## Problem

- Miso has two detail levels, switched with Ctrl+O. The default draws one line per tool call and Verbose adds input and output. In a long turn, call lines and thoughts still bury the answers.
- This affects anyone using the TUI for multi-step work.
- Today the starting level can't be chosen, and the only way to see one call's output is to show every call's output.

## Scope

- **In scope:** the quiet level, the `--quiet` and `--verbose` flags, the `verbosity` setting and its `/config` row, a three-way Ctrl+O, and clicking to show or hide detail in Fullscreen Mode.
- **Out of scope:** a `/verbosity` command, an environment variable, short flags, opening a single group from the keyboard, hover effects, non-interactive output, and changes to `miso acp`.

| Level | Thinking | Tool calls |
|---|---|---|
| **quiet** (new) | duration only | one count per Work Group, plus failed calls |
| **normal** (default, unchanged) | text and duration | one line each, identical repeats folded |
| **verbose** (unchanged) | text and duration | line plus input and output |

Quiet while the Agent works:

```
⏺ Thinking… (5s)
⏺ 4 tools called
```

and once the group is done:

```
+ Thought for 30s
⏺ 10 tools called
  ⎿  shell(cargo test) failed
```

## User Stories

### US-1 (must): Quiet

As a user, I want the Agent's work reduced to a duration and a count, so that I can read its answers.

- Given quiet, when an Assistant Turn holds thoughts and tool calls with no answer between them, then they are drawn as one Work Group, however thoughts and calls alternate.
- Given a group with a running thought, then its first line reads `Thinking…` with the group's total thinking time, counting up. When no thought runs, it reads `+ Thought for 30s`.
- Given thoughts with no recorded times, then the line reads `+ Thought`. Given no thoughts, there is no thinking line. Given no calls, there is no count line.
- Given one call, then the count reads `1 tool called`.
- Given a failed, denied, cancelled or interrupted call, then a line under the count names the call and its status.
- Answers, User Turns, User Shell Calls, answered questions and Delegated Results are drawn as in normal. An answer or an answered question ends the group.

### US-2 (must): Starting level

As a user, I want to choose the level Miso starts in, for one launch or for good.

- Given `miso --quiet` or `miso --verbose`, then the UI starts at that level, whatever `miso.toml` says.
- Given `verbosity = "quiet"` in `miso.toml` and no flag, then the UI starts in quiet. Given neither, it starts in normal.
- The flags work with `--continue`, `--resume` and `--yolo`. They conflict with each other and with subcommands, and they are never saved.
- Given any `verbosity` value other than `quiet`, `normal` or `verbose`, then loading the config fails and the message names the three values.
- Given a value saved in `/config`, then it applies the next time Miso starts. `/reload` leaves the current level alone.

### US-3 (must): Ctrl+O

As a user, I want one key to reach every level.

- When I press Ctrl+O, then the level moves quiet → normal → verbose → quiet.
- Given a held view, when the level changes, then the view stays at the same work. If the line at the top is now inside a group, the view goes to that group.

### US-4 (must): Click to show or hide

As a user, I want to open one group or call in place, so that I can look into it without changing the whole Transcript.

- Given quiet in Fullscreen Mode, when I click any line of a closed group, then its thoughts and calls appear below those lines, drawn as in normal. When I click those lines again, it closes.
- Given a call line in an open group or in normal, when I click it, then that call's input and output show as in verbose. When I click it again, they hide.
- Given a folded line such as `edit(a.rs) ×4`, when I click it, then each of the four calls is drawn with its input and output. Clicking the header line of any of them folds the run again.
- Clicking body text, a card with nothing hidden, or anything in verbose does nothing.
- Given a following view, when I click to open, then the clicked line stays under the pointer and the view is held. The Follow Control offers the way back.
- Dragging still selects and copies. Ctrl+O closes everything opened by a click.

## Constraints

- Only the UI changes, apart from the new setting (ADR-0008).
- Views take typed Props, and a layout is rebuilt only when its inputs move (ADR-0013, ADR-0014).
- Scrollback Mode is frozen to bug fixes (ADR-0024).
- Files stay under 1000 lines. `config_prompt.rs` is at 951 and its tests at 980.

## Context

- `Verbosity` lives in `crates/core/src/view_state.rs` and the UI Store holds the current value. The Composer maps `KeyAction::VerboseToggle` to `UiAction::ToggleVerbosity`, during find too.
- The projection yields the same blocks at both levels, and the level applies when a card is drawn. Scrollback commits rely on this: a `CommitBoundary` must name the same block at either level.
- The two display modes diverge after that. Scrollback Mode uses `render_session_cached`. The Transcript uses `turn_blocks` through `transcript/cache.rs`, which has no commit rules.
- One Assistant Turn spans several model calls: it alternates between `Streaming` and `AwaitingToolResponse`. Grouping within a turn therefore covers a whole tool loop. A steering message starts another turn.
- `ReasoningItem` records optional start and end times.
- An anchor names a block by its first Item (`EntryKey`). An anchor whose Item is gone falls back to the next entry, then to the start of the turn, which would lose the reader's place in a long turn.
- `mouse_selection.rs::release` already recognises a press and release that selected nothing, and discards it.
- `agent_rows.rs` draws a running Subagent's latest activity with today's `Verbosity::Quiet`.

### Research

| Concern | Existing solution | Decision | Current requirement |
|---|---|---|---|
| Level type | `Verbosity` | modify | Third level (US-1) |
| Level key | `KeyAction::VerboseToggle` | modify | Three-way cycle (US-3) |
| Launch flags | `yolo` through `cli.rs`, `main.rs`, `ClientInputs` | modify | `--quiet`, `--verbose` (US-2) |
| Saved setting | `fullscreen` through config, `Setting` and `/config` | reuse (pattern) | `verbosity` (US-2) |
| Card text and status | `ToolHeader`, `BadgeRender` | reuse | Failed call lines (US-1) |
| Durations | `format_duration` | reuse | Thinking time (US-1) |
| Repeated calls | `projection/runs.rs` | reuse | Opened groups and runs (US-4) |
| Grouping thoughts and calls | none | new | Work Group (US-1) |
| What is open | none | new | Click to open (US-4) |
| Click detection | `mouse_selection.rs::release` | modify | Click to open (US-4) |
| Keeping the reader's place | `EntryKey`, `row_of` | modify | Held view across levels (US-3) |
| Live seconds | `shell_clock_secs` | reuse (pattern) | Counting thinking time (US-1) |

## Architecture

### Level

`Verbosity` becomes `Quiet | Normal | Verbose`, with `Normal` the default. It gains its list of values, its config spelling and serde. Today's `Quiet` is renamed `Normal` at every use, including `agent_rows.rs`, so Agent Rows look the same.

In the UI Store, `UiAction::Verbosity` sets the starting level and the toggle action becomes a cycle. The `verbosity` selector returns `Normal` for `Quiet` in Scrollback Mode. The cycle steps from the level that selector returns, so Ctrl+O there still alternates between normal and verbose with no dead press.

### Launch and setting

- `cli.rs` puts `yolo` and `verbosity: Option<Verbosity>` in one launch-options struct shared by `Run`, `Continue` and `Resume`. Two boolean flags in a clap group are parsed into the option there.
- The option passes through `Launch::Client` and `ClientInputs`. `StartupSelectionMetadata` holds the resolved level, and `run/build.rs` dispatches it.
- The setting follows `fullscreen` through `RawConfig`, `Config`, `SavedDefaults`, `Setting`, `SettingKey`, `config/edit.rs` and the General tab.

### Work Group (pure)

A new `crates/ui/components/src/projection/work_group.rs` has one job: given an Assistant Turn's projected blocks, what is open and the time, return the blocks to draw. `turn_blocks` calls it only for `Quiet`. Scrollback's path never does.

A closed group is one entry holding its thinking, count and failure lines, with no blank rows between them. An open group is that entry followed by its members as normal draws them.

### What is open

The Transcript View keeps, for each of its two panes, a set of `Opened::Group(ItemId) | Opened::Call(ItemId)`. It is local because no other View reads it. It is an enum because a group that starts with a call has the same first Item as that call. A folded run is opened as the `Call` of its last Item, the card that draws the run.

The set resets when the pane shows another Session or level. It is part of `TranscriptProps`, so a click lays the Transcript out again, as Ctrl+O does.

### Finding the place

A group has its own `EntryKey`, so its entry and its first member are not confused. The entry records the Items it covers, and an anchor on a covered Item that has no entry of its own resolves to the group.

### Click

On a plain click, `release` finds the entry and row under the pointer in the layout last drawn. If that row can be toggled, it holds the view where it is and changes the set. Closing something can bring the view to the end, where it follows again by the existing rule.

### Thinking time

`transcript_props` passes the time in whole seconds only while a thought runs in quiet. It is a separate prop from the shell clock, so a Subagent's running shell still shows no timer. The cached turn is keyed on it as well as on the tick.

### Growth of existing modules

| Existing module | What it gains |
|---|---|
| `crates/ui/store/src/ui.rs` | starting-level action, cycle, Scrollback rule |
| `crates/ui/views/src/config_prompt.rs` | one row and its choices; new tests go in a new file |
| `crates/ui/components/src/transcript/cache.rs` | open set and thinking time as inputs |
| `crates/ui/components/src/transcript/position.rs` | group key and covered Items |
| `crates/ui/views/src/transcript.rs` | open set per pane, thinking time |
| `crates/ui/views/src/transcript/mouse_selection.rs` | click handling |

### Test surfaces

- **CLI and config:** arguments or TOML in, options, config or error out; saving keeps the file's comments.
- **Projection:** a Session, level and open set in, drawn lines out. Existing normal and verbose expectations pass with only the rename.
- **Transcript View:** mouse events and stores in, frames and Position out.
- **Runtime harness:** the timer advances, unchanged frames rebuild nothing, `flush_on_exit` prints what is shown, and Scrollback Mode draws quiet as normal.

## API Design

- **CLI:** `--quiet` and `--verbose`, mutually exclusive. The help for `--quiet` says it needs Fullscreen Mode.
- **Config:** `verbosity = "quiet" | "normal" | "verbose"`.
- **Client protocol:** `Setting::Verbosity`, `SettingKey::Verbosity` and `SavedDefaults::verbosity`, which defaults to `normal` when an older Daemon omits it. The `MIN_SUPPORTED` note in `crates/daemon/client/src/protocol.rs` covers them, as it does for `Fullscreen`.
- **Keymap:** the ID stays `verbose.toggle`, so existing `[keybinds]` keep working. Only its description changes.

## Data Model

No Session or Session Log changes. `miso.toml` gains one optional key, so nothing needs migrating.

## Trade-offs

- **Fold only in the Transcript's path, not in the shared projection.** A shared fold would change which scrollback lines are stable while a group grows.
- **Three levels, not a separate quiet flag beside `Verbosity`.** Two values could contradict each other.
- **Scrollback Mode draws quiet as normal.** Usage docs and the flag's help say so.
- **Merging loses the order** of thoughts and calls until the group is opened.
- **Quiet does not name the running call.** The Activity Row still shows that work is under way, and a Permission Prompt shows its command.
- **Find searches what is drawn**, so it does not find text in a closed group.
- **A double click toggles once and also selects a word**, because the first click acts on release.
- **Nothing on screen says a line can be clicked.** Usage docs cover it, and Ctrl+O remains the keyboard route.

## Terminology

To be updated in `crates/ui/CONTEXT.md` at implementation:

- **Verbosity:** how much of the Agent's work the Transcript draws: quiet, normal or verbose.
- **Work Group:** in quiet, the thoughts and tool calls between two answers of one Assistant Turn, drawn as one entry.
- **ItemCard**, **Transcript** and the rules that mention both Verbosity modes change to match.

`docs/usage.md` (keys, `miso.toml`, the Config Prompt, the fullscreen transcript) and `README.md` change in the same work.

## Open Questions

None.
