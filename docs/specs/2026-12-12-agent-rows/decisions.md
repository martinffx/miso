# Unattended Decisions: Agent Rows

## T1: plan's owned files missed app.rs and the Agent Store's delivered set

- **Answer:** T1 also edits `src/ui/realm/app.rs` (renamed `Id::AgentRows`), and deletes the `delivered` selector and `ChildrenSlice.delivered` set (`src/ui/store/agent.rs`, `src/ui/store/agent/children.rs`) instead of keeping them alive under `#[cfg(test)]`.
- **Why:** The rename does not compile without `app.rs`. Rows filter on `ChildView::outcome()`, which left the set with no production reader; `record_delivered_results` gating on `outcome_moved` alone is equivalent because a first delivery always moves the outcome.

## All tasks: the `daemon` Cargo feature no longer exists

- **Answer:** Validate with `make lint` and `cargo test --locked` only; ignore plan.json T6's "with --features daemon".
- **Why:** `Cargo.toml` has no `[features]`; the daemon build is now the only build.

## T2: footer test compared the last two frame rows

- **Answer:** `run/tests/footer_rows.rs` now compares the Status Bar and Mode Line text before and after a child-only publish (keeping the `footer_kept` pointer check) instead of the last two frame rows; `run/tests/agent_events.rs` expects the "Enter inspect" hint.
- **Why:** With Agent Rows between the Status Bar and the Mode Line, the last two rows are an Agent Row and the Mode Line, and the row legitimately changes on a child publish. The hint test asserted the deleted Space toggle text.

## T4: inspector hint and two run tests outside the owned files

- **Answer:** The inspector hint keeps "Ctrl-C stop viewed agent" after "↑↓ agents · PgUp/PgDn scroll · Esc back". `run/tests/agent_events.rs` and `run/tests/model_theme_picker.rs` now expect Down to view the first Agent Row directly instead of opening the Agents picker.
- **Why:** Ctrl-C still stops the viewed child and existing tests assert the hint names it. Both run tests asserted the Down-opens-picker behaviour T4 replaces.

## Batch 1 review: docs/usage.md describes the removed blocks

- **Answer:** T6 also updates `docs/usage.md`'s "Watching children" section (rows under the Status Bar, Down/Up/Esc, one-line outcome; no Space, Left/Right or three-line blocks).
- **Why:** The batch reviewer found the section still describes Agent Blocks; plan.json T6 missed the file.

## T6: ADRs 0009 and 0011 still say Subagent Run and Agent Blocks

- **Answer:** Leave the ADRs unchanged; fix the vocabulary list in `.agent/skills/miso-development/references/agent.md` instead.
- **Why:** ADRs record decisions as made; rewriting their terms would edit history. The skill reference is live guidance and must use current glossary terms.

## Final review round 1: build_rows widened for tests (blocking), and two Avoid-word names

- **Answer:** `build_rows` is private again; the agents viewport and render-cache tests drive the AgentRows component (`height_within` then `view_for_test`). In the same files, the test local `blocks` and helper `block_text` were renamed `rows` and `row_text`.
- **Why:** Conventions rule on test-only production code (visibility widened only for tests) held in verification. The two renames are non-blocking but sat in the files being fixed; the other non-blocking findings are filed as follow-ups.
