# Unattended Decisions: Agent Rows

## T1: plan's owned files missed app.rs and the Agent Store's delivered set

- **Answer:** T1 also edits `src/ui/realm/app.rs` (renamed `Id::AgentRows`), and deletes the `delivered` selector and `ChildrenSlice.delivered` set (`src/ui/store/agent.rs`, `src/ui/store/agent/children.rs`) instead of keeping them alive under `#[cfg(test)]`.
- **Why:** The rename does not compile without `app.rs`. Rows filter on `ChildView::outcome()`, which left the set with no production reader; `record_delivered_results` gating on `outcome_moved` alone is equivalent because a first delivery always moves the outcome.

## All tasks: the `daemon` Cargo feature no longer exists

- **Answer:** Validate with `make lint` and `cargo test --locked` only; ignore plan.json T6's "with --features daemon".
- **Why:** `Cargo.toml` has no `[features]`; the daemon build is now the only build.
