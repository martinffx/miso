# Unattended decisions

## T1: a timing script is more than P1-P4 needs

- **Answer:** No `scripts/time-crates.sh`. `timings.md` holds the baseline and says how it was measured. The new-worktree build has one sample, not three, and the 15% repeat check was not run.
- **Why:** The user cut the timing work short.
- **Source:** Loop batch 1

## T4, T10, T25: plan paths that main has moved or taken

- **Answer:** The skill is at `.agents/skills/miso-development/`. The new ADR is `docs/adr/0025-workspace-crates.md`.
- **Why:** #146 moved the skill, and ADRs 0023 and 0024 exist.
- **Source:** Loop batch 1
