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
