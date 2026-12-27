# Unattended decisions

## T1: a timing script is more than P1-P4 needs

- **Answer:** No `scripts/time-crates.sh`. `timings.md` holds the baseline and says how it was measured. The new-worktree build has one sample, not three, and the 15% repeat check was not run.
- **Why:** The user cut the timing work short.
- **Source:** Loop batch 1

## T4, T10, T25: plan paths that main has moved or taken

- **Answer:** The skill is at `.agents/skills/miso-development/`. The new ADR is `docs/adr/0025-workspace-crates.md`.
- **Why:** #146 moved the skill, and ADRs 0023 and 0024 exist.
- **Source:** Loop batch 1

## T2, T3, T7, T10: how the first phase was run

- **Answer:** T2, T3 and T7 ran in parallel. `src/miso_core/` was a staging module for shared types before the crate existed. `ShellResult` and `normalize_path` also moved to core. Each phase got one independent review instead of repeated review rounds.
- **Why:** The design's list of imports to cut missed `ShellResult` and `normalize_path`. The user asked for speed.
- **Source:** Loop, phase 1

## T13: where shared UI values live

- **Answer:** `TurnSummary` and its kin are in `miso_core::turn`; `Verbosity`, `ExitConfirmation`, `CopyOutcome` and `Position` in `miso_core::view_state`. The Runtime owns the Stream Section through a small holder, `StreamPlanner`, which the plan did not name.
- **Why:** Stores and Components both read these values and must not import each other. The Stream Section caches drawn lines, so neither crate can hold it.
- **Source:** Loop, phase 5

## T14, T15: public modules and one moved test helper

- **Answer:** `miso-ui-components` and `miso-ui-store` keep some modules public instead of listing every item. The `tool_progress` tests render through a local helper that copies the call `StreamSection` makes, because the section now lives above them; `section/clock_tests.rs` still covers the wiring.
- **Why:** The Views use many items by topic, and a flat list would hide where they come from. The review found both and rated them minor.
- **Source:** Loop, phase 5

## T18: `Providers` has a third method

- **Answer:** `credential_status` for one provider sits beside `get` and `statuses`.
- **Why:** Finding one in `statuses()` reads every profile and loses the hint for a missing one.
- **Source:** Loop, phase 7

## T22: `Root` keeps public fields

- **Answer:** `start_root(RootSpec)` returns a `Root` whose Live Session, context, sandbox and read roots stay public fields.
- **Why:** The Daemon reads the first three and sets `close` before it spawns the root. The review suggested read-only accessors; nothing writes the other fields today, so the extra methods would guard against no real caller.
- **Source:** Loop, phase 8

## After T25: the size limit counts production code only

- **Answer:** ADR-0025 caps a crate at 50k lines of production code and has no minimum. It was 10-50k lines, tests included.
- **Why:** `miso-agent` was at 47k lines, but about 35k of them are tests, and an edit there builds in under 6 s. Estimated production code: `miso-core` 20k, `miso-ui-views` 11k, `miso-agent` 10k, every other crate under 8k. The rule no longer limits how long a crate's tests take to build.
- **Source:** User
