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
