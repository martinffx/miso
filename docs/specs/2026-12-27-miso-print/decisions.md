# Unattended Decisions: miso print

## T1: three miso-acp test files import a module the plan deletes

- **Answer:** T1 also modifies `crates/daemon/acp/src/tests/follow.rs`, `tests/unfinished.rs` and `tests/real_loop/run.rs`, import lines only. `tests/follow.rs` stays in `miso-acp`, although it covers only moved code.
- **Why:** The plan deletes `crates/daemon/acp/src/replicas.rs` but does not list these files, so the test target fails with E0432. A re-export shim would keep a dead path alive only for tests. Four other ACP test files use the helpers in `tests/follow.rs`, and its assertions still run against the moved code.
- **Source:** `feat/print-follow`, batch 1

## crates/daemon/client/src/follow/prompt/stops.rs:223: the credential screen stopped PR 1's first review

- **Answer:** False positive. The stopped review was discarded and a new one started with fresh agents. Every read stays screened, line 223 is withheld from reviewers and reported as a coverage gap, and any other block stops the review again.
- **Why:** The screen's `credential assignment` rule matched a test fixture that sets `PreparationFailure.token` (`crates/core/src/protocol.rs`), which is an `@` mention in a prompt, to a missing file's name. Count-only checks confirmed this without printing the line. The file is an unchanged move from `miso-acp`. The review skill does not say whether a review may restart after a cleared false positive, so this is the Resolver's reading of it.
- **Source:** `feat/print-follow`, review round 1

## crates/daemon/client/src/follow/tests.rs:48: the new tests repeat a miso-acp test helper

- **Answer:** Both now call `feed_commit`, in a new file the plan does not list, `crates/daemon/client/src/test_support.rs`, behind the `test-support` feature. `crates/daemon/acp/src/tests/harness/script.rs` changes to use it.
- **Why:** Both helpers held the same rules for turning a commit into the Feed's updates. ADR-0025 puts test helpers shared between crates behind `test-support`. The production code that splits a commit is private to `miso-session` and sends to followers, so using it would mean changing production code for a test. `miso-print`'s scripted Daemon (T9) can use the same helper.
- **Source:** `feat/print-follow`, review round 1
