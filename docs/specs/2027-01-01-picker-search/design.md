# Picker Search

Search in the Command Picker (`/`) and the File Reference picker (`@`) that finds what was meant, learns what the user picks, and completes with Tab.

## Problem

Anyone typing `/` or `@` in the Composer gets poor results, and works around them by typing full names or pressing Down.

- **`@` cannot find most files.** The scan keeps 200 files before the query is applied. In a fresh worktree every modified time is the same, so the shallowest files win. Simulating that cut on this repository (1,299 tracked files), none of the 13 paths containing `picker` survive, nor any of the 144 containing `agent_loop`.
- **`/` ranks badly.** A query inside a name ranks the same as one inside a description. `/plan` puts `/oracle-grill-me` first and `/spec-plan` sixth.
- **Neither learns.** A skill used ten times a day ranks no higher than one never used.
- **Tab does nothing** in either picker.

## Scope

- **In scope:** matching, ranking, frecency, highlighting of matched letters, and Tab in the two Composer Pickers; the File Reference scan's 200-file cut.
- **Out of scope:** the Modal pickers (`/model`, `/theme`, `/mode`, `/agents`), find in the Transcript, learning per query, settings for any of this, directories as `@` results, and the scan's 10,000-entry limit.

## User Stories

All are **must**.

- **US-1: Find any file.** As a user, I want `@` to search every scanned file, so that deep or old files can be found.
  - Given a workspace with more than 200 files, when I type part of any scanned file's name after `@`, then that file matches, whatever its depth or age.
- **US-2: Names beat descriptions.** As a user, I want `/` to search names first, so that the command I named is on top.
  - Given the skills in the Problem above, when I type `/plan`, then the built-in `/plan` is first, as an exact name, `/spec-plan` is next, and no row is there only because of its description.
  - Given no name matches, when descriptions contain the query, then those rows are listed.
- **US-3: Loose typing.** As a user, I want words in any order and letters with gaps to match.
  - `/rev` puts `/code-review` first, above `/gfreview`, where "rev" is in the middle of a word.
  - `/spl` lists `/spec-plan` and `/spec-loop`. The one with more frecency is first; with no picks, `/spec-loop` is the closer match.
  - `/loop spec` finds `/spec-loop`; `/cmt` finds `/code-commit`; `@picker tests` finds paths containing both words.
- **US-4: It learns.** As a user, I want what I pick often and recently to come first.
  - Given I often pick `/spec-plan`, when I type `/sp`, then it comes before the other `spec-*` skills.
  - Given I have picks, when I type a bare `/` or `@`, then they lead the list (after Agents, in `@`).
  - Given a favourite that matches only by scattered letters, when another name contains the query, then the favourite comes after it.
- **US-5: It remembers.** As a user, I want picks kept across runs and shared by every repository and worktree.
  - Given I picked `src/app.rs` in one worktree, when I type `@` in a new one that has that file, then it ranks as picked. A path the scan did not find is never shown.
- **US-6: No surprises.** As a user, I want habits never to put a disruptive command under Enter.
  - An exact name is always first.
  - `/clear`, `/quit`, `/exit`, `/restart` and `/yolo` never gain frecency.
- **US-7: Arguments still work.** As a user, I want to type a skill's arguments without the picker reading them.
  - Given `/spec-plan` typed in full, when I type a space, then the picker closes and the draft stays. `/spec-plan add search` is then sent with one Enter.
  - `/plan` is the one built-in that takes an argument, so a space treats it as it does a Skill: `/plan add search` is also sent with one Enter.
  - A space after or over any other built-in edits the query, and the list stays open.
- **US-8: Tab completes, then cycles.** As a user, I want to finish a name without leaving Tab.
  - `/rev`, Tab gives `/code-review`: the top row does not begin with the query, so there is nothing to fill in first.
  - Given I pick `/spec-plan` more than `/spec-loop`, `/spl`, Tab gives `/spec-plan`, and Tab again gives `/spec-loop`.
  - `/sp`, Tab gives `/spec-`; each further Tab shows the next match in the draft (`/spec-plan`, `/spec-loop`, …) and wraps round. Shift+Tab goes back.
  - Given the only match is a built-in, Tab shows it in the draft and the list stays open; Enter runs it.
  - Tab never runs a command or sends the draft.
- **US-9: See why.** As a user, I want the letters that matched highlighted in each row.

## Constraints

- The UI ranks; the Daemon only scans. The UI never imports the Daemon's side of the scan's work (ADR-0008).
- Ranking runs on each keystroke over up to 10,000 files, so it makes one pass and never looks a match up by searching the list.
- No new dependency. `nucleo-matcher` is already used for `@`.
- Files stay under 1,000 lines, aiming for 500 (ADR-0003).

## Context

| Concern | Existing solution | Decision | Current requirement |
|---|---|---|---|
| Scan | `discover_file_references` in `crates/core/src/file_search.rs` walks 10,000 entries, sorts, keeps 200 | modify | US-1 |
| `@` ranking | `rank_file_references` in `crates/ui/views/src/file_reference.rs`; a linear lookup per match | modify | US-1, US-4 |
| `/` ranking | `visible_items` and `name_rank` in `crates/ui/views/src/slash/picker.rs`; substring over name and description | modify for commands only | US-2, US-3 |
| Fuzzy matching | `nucleo-matcher`, in `@` only | reuse | US-3, US-9 |
| Remembered picks | `RecentModels` in `crates/core/src/recent_models.rs`: a private JSON file in the state directory, read on each use | reuse the pattern | US-5 |
| Frecency | none | new | US-4 |
| Draft preview | `CommandPicker` writes the highlighted row into the draft on Up and Down (`Preview`) | reuse for `/`, extend to `@` | US-8 |
| Forwarded keys | `PickerKey` in `crates/ui/store/src/ui/picker.rs`, sent by the Composer | modify | US-8 |

How it works today: the Composer keeps the keyboard and edits the draft. It forwards the picker's keys as UI Store requests. The Picker reads its query from the draft in `on`. For `@`, the Daemon scans when the picker opens and the Client ranks the answer.

Things to know:

- Built-ins run on Enter; Skills are inserted as text. That does not change.
- While a Composer Picker is open, Tab and Shift+Tab do nothing today: the pickers take keys before the keymap, so Shift+Tab does not cycle the Mode there.
- A letter typed over a preview extends the query the user typed, not the previewed name. That does not change.

## Architecture

### Terms

To be added to `crates/ui/CONTEXT.md` with the implementation:

- **Pick**: a row the user accepted in a Composer Picker. Highlighting or previewing a row is not, by itself, one.
- **Frecency**: how often and how recently something was picked, as one score. _Avoid_: recents, popularity. Recent Models is separate and stays ordered by recency alone.

### Modules

| Module | Role | Kind |
|---|---|---|
| `crates/core/src/frecency.rs` (new) | Stores picks at one path, records a pick, and returns scores. Takes the time as an argument. | IO edge over pure scoring |
| `crates/ui/views/src/ranking.rs` (new) | Query, names and scores in; ordered matches with matched letter positions out. Used by both pickers. | pure |
| `crates/ui/views/src/picker/complete.rs` (new) | What Tab does, given the query, the matches and whether a row is previewed | pure |

What existing modules gain:

| Module | Gains | Loses |
|---|---|---|
| `crates/core/src/file_search.rs` | nothing | `max_discovered`, the sort and the cut; the ordering rules move to the Client |
| `crates/ui/views/src/file_reference.rs` | the file tie-breaks | its own matching loop |
| `crates/ui/views/src/slash/picker.rs` | commands are shown in the order given, as files are; matched positions on a row | nothing: Modals keep `name_rank` and their filter |
| `crates/ui/views/src/slash/render.rs` | drawing of matched letters | |
| `crates/ui/views/src/picker/composer_picker.rs` | for `/`: loading scores on open, ranking on a query change, recording Picks | |
| `crates/ui/views/src/picker/file_picker.rs` | for `@`: loading scores on open, ranking on a query change, recording Picks, the preview | |
| `crates/ui/store/src/ui/picker.rs` | `PickerKey::Complete` | |
| `crates/ui/views/src/composer.rs` | maps Tab and Shift+Tab for the Composer Pickers only, so Modals are unaffected | |
| `crates/ui/views/src/startup.rs`, `src/app.rs` | the two stores, `None` in tests, as `recent_models` is | |

### Matching and order

A query is split on spaces; every word must match, in any order, ignoring case. Each match falls in the first group that fits:

1. **Exact**: the name is the query. For a file, the whole path.
2. **Word start**: the name contains every word as typed, each at the start of a word in the name (`rev` in `code-review`).
3. **Inside**: the name contains every word as typed, at least one only in the middle of a word (`rev` in `gfreview`).
4. **Fuzzy**: the letters appear in order with gaps (`spl` in `spec-loop`).

For `/` only, when no name matches, rows whose description contains the query are listed.

Within a group, rows are ordered by:

1. Frecency, highest first. Something never picked has none.
2. Match quality: the matcher's score, which favours letters that are together or start a word. `@` keeps its boost for file name matches.
3. For `/`, the shortest name, then catalogue order. For `@`, git-changed, newest modified, shallowest, then path, as today.

In `@`:

- Agents stay above files, and `./` still names files only.
- Hidden files come last in every group unless the query starts with a dot or the file has frecency.
- The 50 best rows are shown.

With no query, everything is one group, so Picks lead and the rest keep today's order.

### Frecency

This is zoxide's scoring:

- A Pick adds 1 to the item's score and sets its last use to now.
- When a new Pick would take the total of all scores past 1,000, each is first scaled so the total is 900, and items under 1 are dropped. zoxide uses 10,000; picks are rarer than directory changes, and this also bounds the file to about 1,000 items.
- When ranking, the score is multiplied by age: under an hour ×4, under a day ×2, under a week ×0.5, older ×0.25. A last use in the future counts as now.

What counts as a Pick:

| Action | `/` | `@` |
|---|---|---|
| Enter on a row | yes | yes |
| Tab when only one row matches | Skills | yes, once the scan has finished |
| Space over a previewed row | Skills and `/plan` | yes |
| Space after a name typed in full | Skills and `/plan` | not applicable |
| Paste, newline or restored text over a previewed row | no | yes |

So a built-in is a Pick only on Enter, except `/plan`, which a space also picks. The five commands in US-6, Agents and the `scanning files` row are never recorded. Scores are read once, when the picker opens.

### Tab

While the picker is open, Tab does the first of these that applies:

1. **No match:** nothing.
2. **One match:** a Skill, file or Agent is accepted and the list closes. A built-in, `/plan` included, is previewed (`/model `) and the list stays open.
3. **The draft shows the query, the highlight has not moved, the top row begins with the query, and the matches that begin with it share more:** extends the query to that shared start. All matches count, not only the 50 shown. The list narrows and stays open.
4. **The draft shows the query:** previews the highlighted row.
5. **A row is previewed:** previews the next row, wrapping.

Shift+Tab previews the previous row, as Up does.

While files are still being scanned, Tab only previews Agent rows, and never extends or accepts; with no Agent row it does nothing. The `scanning files` row is never previewed or picked.

Other keys over a preview:

- **Space** accepts the row, leaves one space after it and closes. In `/` this is for a Skill or `/plan`; over any other built-in it edits the query.
- **Enter** does what it does now: runs a built-in and puts the user's draft back, or inserts a Skill or file.
- **Esc** closes. `/` puts the user's draft back, as now; `@` puts back the query as typed.
- **A letter or Backspace** edits the typed query, as now.
- **Any other edit** to an `@` preview (a paste, a newline, restored text) keeps the draft as it then stands, closes the list and counts the previewed row as a Pick. In `/` it closes and puts the user's draft back, as now.

`@` uses the same rule as `/`: every move of the highlight previews the row, including Up and Down. Today Up and Down in `@` leave the draft alone. A preview that would pass the input limit leaves the draft as it is.

A space while the draft shows the query separates words, unless the query is exactly the name of a Skill or `/plan` (US-7).

### Highlighting

Matched letters take the theme's accent colour and an underline. The underline keeps them visible on the selected row, which is already reversed. Rows found by description, and Agent badges, are not highlighted.

### Testing

- **`frecency`:** a temporary path and a supplied time. Covers each age band, the scale-down (which keeps the new Pick), a missing or corrupt file, and a failed write.
- **`ranking`:** pure tables of query, names and scores. Covers `/plan`, `/rev` and `/spl` with and without competing frecency, each group and each tie-break.
- **`complete`:** pure tables, including the `/sp` sequence in US-8, a single built-in match and a scan still running.
- **Picker:** through keys, the draft and drawn rows, as the tests in `crates/ui/views/src/picker/tests/` do.
- **Scan:** a real directory with more than 200 files.

Three existing behaviours change, so their tests do too: `down_and_up_move_the_highlight_without_touching_the_draft` (files), `a_space_after_plan_over_another_previewed_row_writes_plan_and_closes` (commands; a space accepts the previewed row) and `caps_discovered_files` (scan).

## API Design

The client protocol does not change shape. `ServerResult::Files` carries up to 10,000 files instead of 200, in no promised order. That is a few megabytes at most against a 64 MiB line limit.

No user-facing error is added. A failed write is logged and the pick is lost, as with Recent Models.

## Data Model

Two files in the state directory, private to the user: `command-picks.json` and `file-picks.json`.

```json
[{ "name": "spec-plan", "score": 12.0, "last_used": 1798793883 }]
```

- `name` is the command name without its `/`, or the workspace-relative path.
- `last_used` is in Unix seconds.
- A missing or invalid file is an empty list, and the next Pick replaces it. There is nothing to migrate.

## Trade-offs

Alternatives considered:

- **Recency alone,** as Recent Models: simpler, but one stray pick outranks a daily habit.
- **Learning per query,** as `helm-adaptive`: stores more and its order is harder to explain. It can be added later.
- **Calling `zoxide`:** it tracks directories only and would be an outside dependency.
- **A second Tab that accepts,** as in Ivy: fewer keys when the top row is right, but a wrong top row means leaving Tab.
- **Ranking in the Daemon:** smaller messages, but a round trip for each keystroke.

Known limitations:

- The order changes with use, so a partial name and Enter may not always give the same row. An exact name does.
- Paths are shared across repositories, so picking `README.md` in one lifts it in all.
- A repository with more than 10,000 files and folders is still only partly searched.
- Two Miso processes saving at the same moment can lose one Pick.
- A file name stored with separate accent marks, as macOS can write them, is found by typing it without the accent, not with a composed one.

## Open Questions

None.
