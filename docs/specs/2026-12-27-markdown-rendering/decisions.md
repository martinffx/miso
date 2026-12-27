# Unattended Decisions

What the unattended run decided where `plan.json` or `design.md` left a gap or was contradicted.

## T2: `Wrap` is exported only to tests

- **Answer:** T2 also edits `crates/ui/components/src/projection.rs`, to drop the test-only condition on the `Wrap` re-export.
- **Why:** `plan.json` does not list the file, but `markdown/` builds wrapping lines and cannot name `Wrap` without it (`projection.rs:18`).
- **Source:** Loop batch 1
