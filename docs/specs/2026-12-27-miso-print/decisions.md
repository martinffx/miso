# Unattended Decisions: miso print

## T1: three miso-acp test files import a module the plan deletes

- **Answer:** T1 also modifies `crates/daemon/acp/src/tests/follow.rs`, `tests/unfinished.rs` and `tests/real_loop/run.rs`, import lines only. `tests/follow.rs` stays in `miso-acp`, although it covers only moved code.
- **Why:** The plan deletes `crates/daemon/acp/src/replicas.rs` but does not list these files, so the test target fails with E0432. A re-export shim would keep a dead path alive only for tests. Four other ACP test files use the helpers in `tests/follow.rs`, and its assertions still run against the moved code.
- **Source:** `feat/print-follow`, batch 1
