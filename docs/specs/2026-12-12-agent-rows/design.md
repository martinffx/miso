# Agent Rows

## Problem

- Running Subagents render as live Agent Blocks stacked above the Composer, each
  with three tail lines, taking up to half the screen. A finished Subagent commits
  a multi-line block to Native Scrollback. Watching one child means opening the
  `/agents` picker and the inspector, then Left/Right between siblings.
- The user of Miso has this problem whenever the root delegates.
- Wanted: subagents that work like Claude Code's. Running children sit quietly
  under the Status Bar, one line each; arrowing into them shows the child.

This is the first of two specs. The second makes Subagents steerable and
resumable and sends Composer input to the Viewed Agent; it builds on this one.

## Scope

- **In scope:** Agent Rows under the Status Bar; Down from an empty Composer into
  the rows; Up/Down between rows with the highlighted row viewed; Status Bar and
  rows pinned while viewing; a one-line outcome in Native Scrollback; removing
  live Agent Blocks, hidden children, the picker's Space toggle and inspector
  sibling keys.
- **Out of scope:** Steering, resuming or messaging a Subagent; a Composer while
  viewing a child; the `max_concurrent_agents` default (spec 2); row filtering or
  search; any Agent, protocol or storage change.

## Terminology

- **Agent Row** (new, `src/ui/CONTEXT.md`): one footer line for a running Subagent,
  or for the Viewed Agent once it has finished. Replaces **Agent Block** and
  **Foreground Agent**, both removed.
- **Viewed Agent** (existing): the highlighted Agent Row *is* the Viewed Agent;
  there is no separate highlight.
- **Subagent** (renamed from Subagent Run, `src/agent/CONTEXT.md`). Code names keep
  their current spelling in this spec; renaming code is not in scope.

## User Stories

**US-1: See running subagents (must).** As a user, I want each running subagent
as one row under the Status Bar, so that I see what is running without it taking
over the screen.
- Given two running children, the footer shows two rows below the Status Bar, each
  with a pulsing dot, coloured badge, assignment and latest activity, truncated to
  the width.
- Given more rows than fit, the footer shows as many as fit plus "+N more", and
  Down still reaches every child.
- Given no running children, no rows show, and no live Agent Blocks appear above
  the Composer.

**US-2: Navigate and view (must).** As a user, I want to move into and between
the rows with the highlighted child shown, so that I can watch any subagent
quickly.
- Given an empty unlocked Composer that is not browsing Composer History, Down
  highlights the first row and shows that child's transcript; the Composer is
  hidden, and the Status Bar and rows stay pinned.
- Given a highlighted row, Down and Up move to the next or previous row and the
  view follows. Up from the first row, or Esc, returns to the root with the
  Composer and its draft.
- Given no running children, Down does nothing beyond Composer History.
- While viewing, PgUp/PgDn/Home/End scroll the transcript and Ctrl-C stops the
  viewed child.

**US-3: Finished children (must).** As a user, I want finished subagents out of
the way but traced.
- Given a child I am not viewing finishes, its row disappears, and once its
  Delegated Result is accepted Native Scrollback gets one line: dot (green, red or
  muted), badge, assignment and outcome.
- Given the child I am viewing finishes, its row stays, showing its outcome, until
  I leave it.
- `/agents` lists every child, running or finished; Enter views it.

**US-4: Root output while viewing (must, unchanged).** Root output that arrives
while viewing a child commits to Native Scrollback once, on return.

## Constraints

- UI only: the hard UI / Agent / Provider split (ADR-0008); components select from
  the Agent Store and the UI Store in their draw, no stored derived state
  (ADR-0013, ADR-0014).
- Files under 1000 lines, aim under 500 (ADR-0003). No touched file grows past 500;
  `src/ui/realm/components/composer.rs` was already 625 and must not grow.
- `make lint` and `make test` pass on both the default and `daemon` builds.

## Context

| Concern | Existing solution | Decision | Current requirement |
|---|---|---|---|
| Live child blocks | `src/ui/realm/components/agent_blocks.rs` (122 lines), `src/ui/views/agent_blocks.rs` (478), half-screen budget in `src/ui/realm/layout.rs:90-118` | delete | Rows replace blocks |
| Running-children selector | `agent_blocks_props` (`components/agent_blocks.rs:21-35`): `live().children()` minus `delivered` (`src/ui/store/agent/children.rs:56-58`) | reuse | Rows list running children; finished ones drop out |
| Rows band | none | new | One line per running child under the Status Bar, "+N more" |
| Identity colour, dot, pulse | `src/ui/views/agent_header.rs:70` (`identity_color`), `:99` (`badge`), `:161` (`header_for`) | reuse | Rows and scrollback share identity |
| Scrollback outcome | `src/ui/views/projection/commit.rs:413-430` → `agent_header::final_lines` (`agent_header.rs:222`), only `ResultDeliveryState::Accepted` joins the stable prefix | modify | One-line outcome; keep the gate |
| Hidden children | `UiState.hidden_children` (`src/ui/store/ui.rs:93`), `UiAction::ToggleChildHidden` (`:159`, `:283-288`), selector (`:336`), Space arm (`src/ui/realm/components/picker/modal.rs:174`), `toggle_hidden` (`src/ui/realm/agents.rs:124`) | delete | No visibility toggle |
| `/agents` picker | `src/ui/realm/agents.rs` `picker_items` (`:156-180`), Enter → `UiAction::Inspect(Some)` | modify | Enter only; the way back to finished children |
| Down from empty Composer | `src/ui/realm/components/composer.rs:300-322` (`recall`): Down with nothing recalled on an empty draft opens the Agents picker | modify | Down enters the rows |
| Viewing a child | `UiAction::Inspect` (`ui.rs:290`), `Base::Inspector` / `Keys::Inspector` (`src/ui/store/screen.rs:34,43`), alternate screen (`src/ui/realm/terminal.rs:318-340`), root output held during inspection (`terminal.rs:369`) | reuse | Highlight views; commit-on-return stays |
| Inspector keys | `src/ui/realm/components/inspector.rs:53-87`: Esc, Ctrl-C, Left/Right siblings (`sibling`, `agents.rs:107`), Up/Down/PgUp/PgDn/Home/End scroll | modify | Up/Down step rows; Left/Right removed |
| Footer under the inspector | `src/ui/realm/app.rs:120-122,186-202`: the inspector base draws only the inspector and the prompt band | modify | Status Bar and rows pinned while viewing |
| Picker vs Status Bar | `layout.rs:165-198` (`footer_rows`) and `app.rs:173-180`: an open picker takes the Status Bar slot | modify | Rows stay below a picker |

Gotchas:
- Plain Down is already Composer History's "newer" step; the rows take over only
  the branch where nothing is recalled and the draft is empty.
- Up/Down are today's inspector scroll keys; scrolling moves to PgUp/PgDn/Home/End.
- The Agents picker is a Modal and takes the Status Bar slot.
- About 2,000 lines of tests pin current behaviour: `realm/agents/tests.rs`,
  `components/inspector/tests.rs`, `realm/run/tests/{agent_blocks,child_inspector,
  agent_events,scrollback}.rs`, `layout/tests.rs`, `screen.rs` tests,
  `composer/tests/{history_intents,pickers}.rs`. There is no storybook; the fake
  Daemon in `realm/run/tests` drives the UI.

## Architecture

The highlighted row is the Viewed Agent: the UI Store's existing `inspected`. No
new state; a row's existence is derived from the Agent Store each frame.

| Unit | Job | Tested through |
|---|---|---|
| `agent_rows(state, viewed) -> Vec<ChildId>` (pure, `realm/agents.rs`) | The ordered rows: running children in launch order, plus the Viewed Agent if it has finished. | Unit tests over an Agent Store state |
| `AgentRows` component (new, `realm/components/agent_rows.rs`) and `views/agent_rows.rs` | Draws each row (dot, badge, assignment, latest activity) with the Viewed Agent highlighted, plus "+N more", windowed so the highlighted row is always shown. | Component render tests on frames |
| `layout.rs` | Places the rows band under the Status Bar (or under a picker in its slot) in the root base and the inspector base; rows take at most a third of the terminal height. | `layout/tests.rs` |
| `app.rs` | The inspector base draws the inspector above the footer (Status Bar, rows), with the prompt band above the footer when one shows; no Composer. | Fake-Daemon run tests |
| Composer `recall` | Down with nothing to recall on an empty draft dispatches `Inspect(Some(first row))` when a row exists, else nothing. | Composer intent tests |
| `AgentInspector` | Up/Down step through `agent_rows`; Up from the first row dispatches `Inspect(None)`. Esc returns, Ctrl-C stops the child, PgUp/PgDn/Home/End scroll. | Inspector component tests |
| `agent_header` outcome line | One line per Delegated Result: dot coloured by outcome, badge, assignment, outcome label. `commit.rs`'s `Accepted` gate is unchanged. | Projection and scrollback tests |

Deleted: live Agent Blocks component and view and their layout budget, the Agent
Store's `delivered` set (rows filter on a child's outcome instead),
`hidden_children`, `ToggleChildHidden`, `toggle_hidden`, `sibling`, the picker's
Space arm and its "Space toggle" text. The alternate screen and the holding of
root output during inspection are unchanged.

Layer boundaries: UI only. Untrusted input is limited to key events, already
routed through the Screen's `Keys`.

Modules that grow:

| Module | Lines now | Gains |
|---|---|---|
| `src/ui/realm/layout.rs` | 278 | rows band in both bases |
| `src/ui/realm/app.rs` | 202 | footer under the inspector |
| `src/ui/realm/agents.rs` | 187 | `agent_rows`, minus `toggle_hidden` and `sibling` |
| `src/ui/realm/components/inspector.rs` | 153 | row stepping, minus siblings and arrow scroll |
| new rows component and view | 0 | about 200 |

## API Design

No protocol or Agent API changes: rows read the children, outcomes and
`delivered` set the Agent Store already publishes. No new UI actions; reuse
`Inspect(Option<ChildId>)` and `OpenPicker(Agents)`, delete `ToggleChildHidden`.

## Data Model

No changes. Session Log and Delegated Result records are untouched; only their
Native Scrollback rendering shrinks to one line. No config changes.

## Trade-offs

- Arrow keys no longer scroll a viewed transcript (PgUp/PgDn/Home/End do), so
  Up/Down can move between rows, as in Claude Code.
- Highlighting is viewing: the user cannot run down the list without the screen
  swapping. Chosen for directness.
- Keep the alternate screen instead of rendering the child inline: Native
  Scrollback cannot hold a child transcript, and commit-on-return already works.
- A one-line scrollback outcome drops the three-line preview; the full result is
  a view away through `/agents`, and the root model still receives all of it.
- Rejected: drawing rows inside the Status Bar component. It mixes two concerns and
  the rows would vanish whenever a picker takes the Status Bar slot.

Known limitations: a viewed child has no Composer until spec 2; no row filtering
or search.

## Open Questions

None.
