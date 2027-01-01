# Decisions: Plan Mode follow-ups

Answers settled during the unattended run, for review. Where one differs from `plan.json`, this file wins.

## T3: the real decision code needs a harness change outside the task's files

- **Answer:** `crates/agent/loop/src/agent_loop/feed_driver.rs`, test support only, gains scenarios with a plan.
- **Why:** it is the only way an ACP test can run the real decisions, which the task asks for.
- **Source:** fix/plan-mode-leftovers, T3

## T3: what an editor shows after Approve with a clean context

- **Answer:** unchanged: the planning prompt ends as cancelled, and a message queued during the review runs in the planning Session. A test now holds the first.
- **Why:** no design says otherwise, the build is in another Session, and the second is the accepted limit in the Plan Mode design.
- **Source:** fix/plan-mode-leftovers, T3

## T1: a too-old Daemon could not be restarted from the new miso

- **Answer:** added as T6. `miso` in a terminal asks once, then stops the too-old Daemon and connects. Declining, `miso -p` and `miso acp` fail with "the daemon is too old for this miso; run miso in a terminal to restart it".
- **Why:** ADR-0015 and a human decision (`docs/specs/2026-12-01-agent-daemon/decisions.md`, P5) promise the offer. The code exited instead, and US-4a was edited to match it with no decision recorded. "Quit every miso" leaves the Daemon up for 5 minutes, and each retry starts them again. T1 makes this reachable, since v0.1.0 is the first release with an older peer.
- **Source:** Resolver, fix/plan-mode-leftovers, after T1
