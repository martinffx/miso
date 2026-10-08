# Status Bar and Mode Line

## Problem

Miso's footer is one plain-text status line that is blank unless a turn was
interrupted or failed. The user cannot see the active model, the git branch, how
much has changed in the working tree, or which Mode is active without opening a
picker. The Mode can be cycled with Shift+Tab, but nothing on screen confirms
the current one. The first Ctrl-C on an idle, empty Composer arms a hidden
500ms exit window with no feedback, so users cannot tell that a second press
will quit.

Claude Code with ccstatusline solves this with a metadata line and a mode line
under the input. Miso users have no equivalent today.

This is Spec 1 of 2. Spec 2 (separate) adds token usage and context-window
percentage, which need provider, agent and session plumbing. This spec only
leaves a place for that segment to be added.

## Scope

**In scope:**
- A Status Bar under the Composer showing model, git branch and diff stat.
- A Mode Line as the bottom row showing the active Mode and the Shift+Tab hint.
- Exit Confirmation: the Mode Line shows `Press Ctrl-C again to exit` for 1.5s
  after the first Ctrl-C on an idle, empty Composer.
- Moving `interrupted` and `error: …` from the old status line to the Activity Row.
- Refreshing git data at startup and when a turn ends, off the UI thread.

**Out of scope:**
- Token counts, cached/in/out totals and context percentage (Spec 2).
- User-configurable or reorderable segments (ccstatusline widget config).
- Subagent count on the Mode Line.
- Icons on the Mode Line.
- Polling git on a timer, or refreshing after individual tool calls.
- Untracked files in the diff stat.
- Any change to the agent protocol, session store or config file.

## User Stories

### US-1: See model, branch and diff — must

As a user, I want the active model, git branch and diff stat under the
Composer, so that I know the working context without opening a picker.

- Given a git repo on `main` with uncommitted tracked changes, when idle, then
  the Status Bar reads `<model>  ⎇ main  (+N,-M)`.
- Given a clean tree, then the diff segment reads `(+0,-0)`.
- Given detached HEAD or no git repo, then the branch and diff segments are
  omitted, with no placeholder.
- Given a repo with no commits, then the branch is shown and the diff segment is
  omitted.
- Given a model switch, then the Status Bar updates immediately; a pending
  model wins, as `current_model_name()` already decides.
- Given no Git Snapshot has arrived yet, then the Status Bar shows the model
  only.

### US-2: Git data stays fresh without blocking — must

As a user, I want branch and diff to update after the assistant works, without
the UI freezing.

- Given startup, then one probe runs in the background.
- Given active work (a streaming turn or a pending tool response) ending as
  Idle, Interrupted or Error, then one probe runs. A turn that never started any
  work, such as a local validation error, does not probe.
- Given a probe already running, when another is requested, then at most one
  more runs after it finishes.
- Given a probe that times out or fails, then the last Git Snapshot stays on
  screen.
- Given the UI thread, then it never waits on git.

### US-3: See the active Mode — must

As a user, I want the bottom row to show the active Mode and how to change it.

- Given Mode `plan`, then the Mode Line reads `plan mode (shift+tab to cycle)`.
  The text uses the Mode id (lowercase), not the display label.
- Given the default install, then only `code` and `plan` exist and Shift+Tab
  toggles between them; configured Modes follow in id order.
- Given Shift+Tab or `/mode` changing the Mode, then the Mode Line updates when
  `ModeChanged` arrives.
- Given the Mode Line in a theme, then it uses the `secondary` style.

### US-4: Confirm exit on Ctrl-C — must

As a user, I want a visible prompt after my first Ctrl-C, so that I know a
second press will quit.

- Given an idle turn and an empty Composer, when Ctrl-C is pressed, then the
  Mode Line is replaced by `Press Ctrl-C again to exit` for 1.5s.
- Given the exit window is open, when Ctrl-C is pressed again, then Miso quits.
- Given an approval overlay is showing, which hides the Mode Line, then Ctrl-C
  does not open the window or quit; an exit prompt nobody can see would let a
  second press quit silently.
- Given the window expires, then the Mode Line returns on the next Tick.
- Given the Composer is edited or a message is submitted while the window is
  open, then the window closes. Other keys, including Shift+Tab, do not close
  it; a Mode change while armed shows on the Mode Line once the window ends.
- Given active work or a non-empty Composer, then Ctrl-C keeps its current
  behaviour (cancel the turn or clear the Composer) and does not arm the window.
- Given an idle turn and an empty Composer, when Esc is pressed, then nothing
  happens: Esc never arms or confirms the window. (Esc and Ctrl-C both send
  `UiMsg::Interrupt`; the message carries an `InterruptSource` so only Ctrl-C
  opens or confirms the Exit Confirmation. Esc still cancels active work and
  clears a draft.)

### US-5: Exceptions appear in the Activity Row — must

As a user, I want `interrupted` and `error: …` where in-flight state already
appears, so that both footer lines hold metadata only.

- Given a Turn Summary of Interrupted or Error, then the Activity Row is
  visible and shows `interrupted` or `error: <sanitized message>`.
- Given a later submission, then the Activity Row returns to its current
  behaviour.

### US-6: Pickers keep working — must

As a user, I want pickers to behave as they do today.

- Given an open picker, then it replaces the Status Bar area and the Mode Line
  stays visible below it.

## Constraints

- Git never runs on the UI thread, and every call has a timeout. The timeout is
  the existing `file_reference_git_timeout_ms`.
- Types carry the rules (ADR-0003): Exit Confirmation is an enum, not
  `Option<Instant>` plus a convention; a missing branch is `None`, not an empty
  string.
- `model.rs` is about 96k and is already past the ~800-line guideline. New logic
  goes in `footer.rs` and `git_probe.rs`; `model.rs` receives wiring only.
- Tests sit at component boundaries: pure footer functions, the layout
  functions, and `Model` driven through `UiMsg`. They do not assert on private
  fields.
- No change to the agent protocol, `Session`, the session store, or
  `config.toml`.

## Context

- **StatusLine** (`src/ui/realm/components/status.rs`) is a one-line `Paragraph`
  of `SafeText` with a single `Style`. It is mounted twice in
  `model.rs`: `Id::Activity` and `Id::Status`. The Model pushes text with
  `refresh_activity()` / `refresh_status()`.
- **Status text** today comes from `status_text()` and is non-empty only for
  `TurnSummary::Interrupted` and `TurnSummary::Error`. `activity_text()` covers
  Streaming and AwaitingToolResponse. `activity_visible()` is true only while
  materializing or streaming.
- **Layout** is vertical: stream, gap, activity, todos, agents, composer,
  status. `layout_metrics`, `composer_height`, `picker_status_height` and
  `layout_areas` reserve and place these rows. Pickers draw over the status
  area through `render_picker_inline`.
- **Mode** is `PromptMode` (`src/prompt.rs`). The UI keeps
  `selection_metadata.current_mode` and a `modes: Vec<ModeCatalogEntry>` whose
  entries carry `id` and `label`. Shift+Tab maps to `ComposerAction::CycleMode`,
  then `UiMsg::CycleMode`, then `cycle_mode()`, then `Command::SetMode`. The
  agent answers with `AgentEvent::ModeChanged(id)`, which updates
  `current_mode`.
- **Model name** comes from `current_model_name()`: `pending_model`, then the
  latest snapshot, then `selection_metadata.current_model`.
- **Git** today: `Project::resolve()` reads the branch once at startup and the
  UI never sees it. `git_changed_paths` in `file_reference.rs` runs
  `git status` with a deadline loop and `file_reference_git_timeout_ms`.
  Nothing computes diff stats.
- **Background work** uses `std::thread::spawn` and `background_tx`, which
  returns results to the Model as `UiMsg` values (file reference search is the
  existing example).
- **Exit window** today: `last_interrupt: Option<Instant>`, compared against a
  500ms constant in `interrupt()`. It is cleared on submit and composer change.
- **Theme** (`UiTheme`) already provides `secondary`, `git_accent`, `diff_add`
  and `diff_delete`.

| Concern | Existing solution | Decision | Current requirement |
|---------|-------------------|----------|---------------------|
| Footer widget | `StatusLine`, single `Style` | modify | Coloured segments (US-1) |
| Interrupt/error text | `status_text()` | delete | Move to Activity Row (US-5) |
| Activity visibility | `activity_visible()` | modify | Show Interrupted/Error (US-5) |
| Layout rows | `layout_metrics` and friends | modify | Mode Line row (US-3) |
| Picker placement | `render_picker_inline` | reuse | Pickers unchanged (US-6) |
| Active Mode | `current_mode`, `ModeChanged` | reuse | Mode Line (US-3) |
| Model name | `current_model_name()` | reuse | Status Bar (US-1) |
| Git with deadline | `git_changed_paths` loop | modify | Extract `run_git_with_timeout` (US-2) |
| Git branch/diff | `Project::branch()` at startup | new | `git_probe.rs` (US-1, US-2) |
| Background result | `background_tx` + `UiMsg` | reuse | `UiMsg::GitProbeFinished` (US-2) |
| Exit window | `last_interrupt: Option<Instant>` | modify | `ExitConfirmation` enum (US-4) |
| Segment styles | `UiTheme` | reuse | Colours (US-1, US-3) |

## Architecture

Functional core and effectful edge, all under `src/ui/realm/`.

### `footer.rs` (pure, new)

- `DiffStat { insertions: u32, deletions: u32 }` and
  `parse_shortstat(&str) -> DiffStat`. Empty output is `DiffStat::default()`.
- `enum GitSnapshot { NoBranch, Branch { name: String, diff: Option<DiffStat> } }`.
  `NoBranch` means detached HEAD or no repo and hides both git segments.
  `diff: None` on a `Branch` means an unborn branch. The enum replaces the
  planned pair of `Option`s, which could represent a diff without a branch.
- `ExitConfirmation { Disarmed, Armed { until: Instant } }` with `arm(now)`,
  `is_armed(now)`, `disarm() -> bool` and `expire(now) -> bool` (the two `bool`
  results say whether the Mode Line needs a refresh), using
  `EXIT_CONFIRMATION_WINDOW = 1.5s`. It replaces `last_interrupt`.
- `status_bar_line(model, Option<&GitSnapshot>, &UiTheme) -> Line<'static>`.
- `mode_line(mode_id, &ExitConfirmation, now, &UiTheme) -> Line<'static>`.
  The armed state returns `Press Ctrl-C again to exit`. Otherwise it returns
  `<id> mode (shift+tab to cycle)`.

### `git_probe.rs` (edge, new)

`probe(root, timeout) -> Option<GitSnapshot>` runs
`git symbolic-ref --short -q HEAD` and `git diff --shortstat HEAD`. A timed-out
or unspawnable call returns `None`, and the Model keeps its previous snapshot.
`symbolic-ref` exits 1 on a detached HEAD and 128 outside a repository; both
give `NoBranch`. An unborn branch still names its branch, and the failing
`git diff … HEAD` sets `diff` to `None`.

*Implementation note:* the plan used `rev-parse --abbrev-ref HEAD`. On an
unborn repository that command exits 128 and prints `HEAD`, which cannot be told
apart from "not a repository", so `symbolic-ref` replaced it.

Both calls go through `run_git_with_timeout` in the shared `git_command.rs`,
extracted from `git_changed_paths` in `file_reference.rs` so there is one
deadline loop that both features depend on. It drains stdout on a reader thread
while it waits, so output larger than the pipe buffer is returned instead of
timing out. The timeout bounds the whole call, including collecting the output:
a process git started that keeps stdout open after git exits yields `None`
rather than a hang. It also it runs git with `LC_ALL=C`, `LANGUAGE=C` and
`GIT_OPTIONAL_LOCKS=0` so parsing is locale independent and the background poll
never takes the index lock.

`ProbeSchedule { Idle, Running, RunningQueued }` is the pure rule that keeps at
most one probe running with one rerun queued; `request()` and `finished()`
return whether to start a probe now.

`spawn(probe, root, timeout, tx)` runs a probe on a background thread and posts
the outcome as `UiMsg::GitProbeFinished`. A probe that panics is reported as a
failed probe (`None`); otherwise the schedule would stay `Running` and probing
would stop for good. `GitProbeFn` is the injectable probe type.

### `components/status.rs` (modify)

`StatusLine` accepts a styled `Text` (one `Line`) as `AttrValue::Text` on
`Attribute::Content`, the same way `StreamView` does. The same component type
is mounted as `Id::Activity`, `Id::Status` and the new `Id::ModeLine`. Plain
`AttrValue::String` content keeps working and is sanitized, so the Activity Row
is unchanged.

### `model.rs` (wiring only)

- New fields: `git: Option<GitSnapshot>`, `git_schedule: ProbeSchedule`,
  `git_probe: Option<GitProbeFn>` (an injectable probe function; `None` in
  `new_test`, so tests never run git), `exit: ExitConfirmation` and
  `clock: Clock` (an injectable time source, so tests move the Exit
  Confirmation window instead of writing `exit`). The schedule lives only on the
  UI thread: the worker posts `UiMsg::GitProbeFinished`, and the handler either goes
  idle or starts the one queued rerun.
- Every `self.turn = …` goes through `set_turn()`. Its contract: commit the
  turn, refresh the Activity Row (the only view that renders turn state), and
  request a Git probe when active work ended (`TurnSummary::is_active()` to not
  active). Callers do not repeat those refreshes. The Status Bar no longer
  depends on the turn, so turn changes do not refresh it.
- `request_git_probe()` runs at startup and from `set_turn`. It asks the
  `ProbeSchedule`, and `git_probe::spawn` posts
  `UiMsg::GitProbeFinished(Option<GitSnapshot>)` on `background_tx`. A request
  while one is running queues exactly one rerun.
- `refresh_status()` renders `status_bar_line(current_model_name(), …)`. A new
  `refresh_mode_line()` runs on `ModeChanged`, arming, disarming, expiry
  (`Tick`), and theme changes. `refresh_status()` runs on model switches,
  session snapshots (which can confirm a pending model), probe results and
  theme changes.
- `interrupt()`'s idle branch uses `ExitConfirmation`. Submit and composer
  change disarm it, where `last_interrupt` was cleared.
- `activity_text()` also returns `interrupted` and `error: …`, and
  `activity_visible()` is true for Interrupted and Error. `status_text()` is
  deleted. Live work (`Reading files...`, streaming) outranks a stale exception,
  and when the agent has disconnected only the exception is shown.
- Layout: `MODE_LINE_HEIGHT = 1`. `LayoutMetrics` gains `mode_line_height` and
  `LayoutAreas` gains `mode_line`, placed after `status`. The new height joins
  the reserved-height sums in `composer_height`, `layout_metrics` and
  `todo_layout_metrics`. One pure `footer_rows(terminal_height, activity_visible,
  picker) -> FooterRows { status, mode_line }`, built on `fixed_rows` (stream,
  gap, Composer text row and the Activity Row when shown), holds both give-way
  thresholds and the picker rule, so the Composer keeps its text row in a short
  terminal: the Mode Line drops first (below 7 rows, 8 with the Activity Row),
  then the Status Bar (below 6 rows, 7 with the Activity Row). An open picker
  replaces the Status Bar, always keeps at least one row, and is capped by the
  rows left after `fixed_rows` and the Mode Line.
- The probe's repo root is `selection_metadata.current_working_directory`. The
  planned `StartupSelectionMetadata.workspace_root` field was dropped: the
  working directory already reaches the UI and file reference search uses it the
  same way.

### Terminology

Recorded here; `CONTEXT.md` is updated at implementation time.

- **Status Bar**: the metadata row under the Composer (model, branch, diff).
  Replaces the old status line, which no longer carries interruption or error
  state.
- **Mode Line**: the bottom row showing the active Mode, or the Exit
  Confirmation prompt.
- **Git Snapshot**: the branch and diff stat read by one probe.
- **Exit Confirmation**: the 1.5s window after a first Ctrl-C on an idle, empty
  Composer in which a second Ctrl-C quits.

## API Design

None. There are no endpoints, no `Command` or `AgentEvent` changes, and no new
config keys. The new in-process contracts are
`UiMsg::GitProbeFinished(Option<GitSnapshot>)` (`None` means the probe failed and
the previous snapshot stays), `UiMsg::Interrupt(InterruptSource)` (Ctrl-C versus
Esc), `Id::ModeLine`, and the injectable `GitProbeFn` and `Clock`.

## Data Model

None. A Git Snapshot is recomputed each launch and never persisted. No session
or config migration.

## Trade-offs

- **Chosen: pure footer functions plus a git probe** that reuses the existing
  push model and keeps `model.rs` growth to wiring.
- **Rejected: a self-contained Footer component** that owns its state and
  receives updates through `AppComponent::on`. It is better encapsulated, but it
  departs from how the rest of the UI is fed and needs a heavier subscription
  for snapshots.
- **Rejected: configurable ccstatusline-style widgets.** No current requirement.
- **Rejected: refresh after file-mutating tools.** It couples the footer to the
  tool system.
- **Rejected: periodic polling.** It runs git constantly, for no gain over
  turn-end refresh.
- **Known limitations:**
  - The diff counts tracked changes against `HEAD` only; untracked files are not
    included.
  - Edits made outside Miso appear after the next turn ends.
  - A probe also starts when Ctrl-C sets `Interrupted`, which can be before the
    agent has actually stopped. Edits that land in between show after the next
    turn ends.
  - A repo with no commits shows the branch but no diff.
  - An armed Exit Confirmation expires on Tick (250ms interval), so the Mode
    Line can return up to 250ms late.
- **Spec 2 hook:** token usage is added as one more argument to
  `status_bar_line`. Nothing is rendered for it now.

## Open Questions

None.
