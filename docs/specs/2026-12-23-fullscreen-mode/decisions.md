# Decisions

Corrections approved by the human before the run started, then Unattended Decisions made during it.

## Before the run

- **PRs:** six stacked draft PRs, one per phase, each reviewed until clean.
- **ADR number:** ADR-0024, because open PR #147 also adds an ADR-0023.
- **Storybook:** the mock in `design/storybook/` changes with the UI it mirrors, in the same commit.
- **Commits:** T3-T5, T7-T8, T11-T13 and T15-T16 are one commit each, as `plan.json` says.
- **Codex:** the port stays pinned to `af74524125`. Later upstream changes to the ported files serve features the design leaves out.
- **Libraries:** `arboard` 3.7 without its image support and with `wayland-data-control` is the only new library. `unicode-segmentation`, already in `Cargo.lock`, becomes a direct dependency. tuirealm and ratatui stay.

# Unattended Decisions

## T1: the streaming row count does not agree with the wrap, as the plan assumes

- **Answer:** fix it in its own commit before T1, in `src/ui/views/projection/commit.rs`, which T1's file list leaves out. T1 stays a pure refactor, and its agreement test covers every width from 0 to 80.
- **Why:** `wrapped_answer_prefix_line_count` counts with a one-cell gutter, but answers are drawn with a two-cell one (`⏺ `). At a fixed width this only delays a commit. A resize while an answer streams can lose or repeat text in scrollback. `design.md`, Scope, allows bug fixes in Scrollback Mode, and the drawn rows do not change.
- **Source:** Loop batch 1

## `wrapping_and_margins.rs`: a test this run added duplicates a broader one

- **Answer:** delete `streaming_response_stable_count_counts_the_two_cell_answer_gutter`, after checking that `a_streaming_answer_commits_the_rows_its_complete_lines_wrap_to` fails with the old one-cell gutter.
- **Why:** the kept test checks the same count at every width from 0 to 80, and two resize tests cover the visible bug. The deleted test was never on `main` and no acceptance criterion names it.
- **Source:** Finish review round 1, PR 1

## `logical.rs`: two gutter fields must have the same width, and only a comment says so

- **Answer:** `Content::Text` carries one `gutter` and `shows_gutter`. Rows that do not show the gutter are indented by as many blank cells.
- **Why:** ADR-0003, decision 2. The wrap measured one field and the streaming row count the other, so a mismatch would bring back the row-count bug. `design.md` still describes what is drawn: the continuation prefix is now derived from the first.
- **Source:** Finish review round 1, PR 1

## PR 1 follow-up pass: minor findings left as they are

- **`terminal.rs`, an import only `inspection_tests.rs` uses:** left. T2 requires that file unmodified, and it gets `Paragraph` through `use super::*`.
- **`render.rs`, paragraph lines joined and split again:** left. `main` does the same, the cost is unmeasured, and it stays inside one function.
- **`tests/logical_lines.rs`, the snapshot's fallback tag omits modifiers:** left. Only the name badge reaches it, and the badge sets none.
- **`theme.answer_text`, which nothing reads:** left to miso-gmjf, which covers both removing it and using it.
- **Source:** Finish follow-up pass, PR 1

## `design.md`: Position ownership and two delivery rows disagreed with `plan.json`

- **Answer:** `design.md` now says that the UI Store's transcript slice owns the Position, and lists T3-T5 and T11-T13 as one commit each.
- **Why:** `plan.json` T5 and T13 and ADR-0014 already put the Position there, and "Before the run" already sets the commits. PR 2 is built from this text.
- **Source:** Finish follow-up pass, PR 1
