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

## T10: work that starts between the busy check and the prompt being taken up

- **Answer:** Changes the approved contract. The original rule looked for a takeover only once the prompt was taken up. Now any Assistant Turn open before then is a takeover too: the run fails, decides nothing and sends no Cancel. An accepted prompt stays there and may still run, and stderr says so. Ctrl-C before then cancels as the TUI's Stop does and exits 130. T10, T11 and the known limits in `design.md` follow.
- **Why:** The prompt queues behind such a turn, and a call in it can wait for a person, which US-4 forbids. The Protocol cannot withdraw one queued prompt, and Cancel would stop the other Client's work (`crates/agent/CONTEXT.md`). Not verified in code until T10 is built.
- **Source:** `feat/print-follow`, follow-up pass

## T10 and T11: what a takeover promises, and Ctrl-C before the prompt is taken up

- **Answer:** Changes the approved contract. A takeover is judged from Session state, so a fresh Snapshot shows it too, and is reported only once the submission is answered. Ctrl-C always exits 130 and cancels the root's work unless a takeover was already seen. T11 now depends on T10 and also modifies `crates/daemon/client/src/follow/replicas.rs`. If a fresh Snapshot leaves unclear who started a turn, it is a takeover, because failing the run is safer than denying another Client's calls. Three cases the code did not settle are tests in T11.
- **Cost:** Ctrl-C can stop another Client's turn, `!` command or Subagents in the same Session, and return their prompt that the model has not started on to the Composer. In a rare race the user's own prompt still runs after Ctrl-C, and stderr warns of it.
- **Why:** The Daemon can refuse a submission, or fail to load its files, after another turn has started. Sending no Cancel would leave the prompt to run after Ctrl-C, against US-7 (`crates/agent/loop/src/agent_loop/work.rs`). After a lag, only the Snapshot shows a turn that started.
- **Source:** `feat/print-follow`, review round 3

## T9: Follow gives its own root to the prompt calls

- **Answer:** Left out of PR 1 and added to T9, with its files. Each prompt call moves onto `Follow`, which passes its own root, and `split` goes.
- **Why:** No current caller passes the wrong Session, and T10 needs a different Subagent check from `miso-acp`, so the shape is clearer with the second caller.
- **Source:** `feat/print-follow`, follow-up pass

## T5, T7, T12 and T13: spec text that disagreed with the plan or the code

- **Answer:** `design.md` now names `miso-ui-components` for the piped-text note (T5) and stops reading stdin over the limit (T12). T7 also updates the Daemon entry in the root `CONTEXT.md`. T13 says `--continue` is refused after a model call that failed before it started.
- **Why:** The block is built in `crates/ui/components/src/projection/item.rs`. An endless pipe would never be refused. In-process hosting makes the glossary's claim about the Daemon false. A later failure leaves no queued prompt (`crates/agent/loop/src/agent_loop/provider_call.rs`).
- **Source:** `feat/print-follow`, follow-up pass

## T3: piped text pushes Command past its size limit

- **Answer:** `Action::ToolResponse` now holds a `Box<UserMessage>`, so T3 also changes `crates/core/src/protocol.rs`, the loop's `command.rs` files and the tests that build that Action.
- **Why:** `UserMessage` gained a field and sits inline in `Command`, which a test keeps within 128 bytes. Boxing keeps the limit and leaves the wire form unchanged, which a test checks.
- **Source:** `feat/print-piped-text`, T3

## T7: processes started in the user's terminal

- **Answer:** Shell commands, MCP servers and `claude` now lead a session of their own, not only a process group. T7 therefore also changes `crates/agent/tools` and `crates/claude-agent`, for the Daemon too.
- **Why:** A Daemon started by a Client has no terminal, but `miso -p` does. A sandboxed command could write to `/dev/tty`, or hang reading from it. Review of PR 3 reproduced both. The kill of the whole group is unchanged.
- **Source:** `feat/print-hosted`, PR 3 review

## T7: the check with a real `claude` moves to T12

- **Answer:** The manual check that `claude` ends on a normal exit and on a second Ctrl-C runs with the real binary in T12, not with a temporary program in PR 3.
- **Why:** Nothing calls `Hosted` before T12, and the binary is what users run. A problem found there is fixed in PR 3.
- **Source:** `feat/print-hosted`, T7
