# Unattended Decisions

Answers settled during the unattended run, for review. Where one differs from `plan.json`, this file wins.

## Start: file scopes in plan.json are incomplete

- **Answer:** Widen each task's files where the change needs it: T2 `crates/agent/CONTEXT.md`; T3 `crates/provider/CONTEXT.md`; T4 `live_session.rs`, `agent_loop.rs` and `continuation.rs`; T6 `provider_call.rs`; T8 `sessions/tests.rs`; T9 `mcp.rs` and `mcp/tests.rs`; T11 `agent_loop.rs` and the coordinator; T12 and T13 the server crate's `Cargo.toml`. T5 also depends on T2.
- **Why:** A check of the plan against the code before Start. The human approved these corrections with the run.
- **Source:** Start

## T2: which waiting results are sent again after a second cut-off

- **Answer:** Recovery leaves results whose answer was cut off `Submitting`, not `Pending`. No query infers it from the count. A second cut-off before the resend counts again. This replaces "return the Accepted results to Pending" in T2; they are still sent again.
- **Why:** With `Pending`, results that were only waiting would wake main after a provider failure. `Submitting` already opens the start latch and holds the root live.
- **Source:** `feat/restart-continuation`, batch 1. Carried by T2, wired by T6.

## T2: the answer to a lone User Shell Call is cut off

- **Answer:** Its User Turn returns to Ready, so the answer is asked for again. The command is not rerun. A command that was still running stays Interrupted and Recorded.
- **Why:** Such a turn is sent by itself today, so losing its answer would break US-1.
- **Source:** `feat/restart-continuation`, batch 1. Carried by T2.

## T2: a Subagent settled but main had not imported its result

- **Answer:** The wake query counts it, unless it was Cancelled. When recovery imports it into an idle root that is not Stopped, main answers it.
- **Why:** US-5 promises main one result, and an idle main would otherwise not react.
- **Source:** `feat/restart-continuation`, batch 1. Carried by T2 (query) and T10 (reaction).

## T2: a second crash before a reopened approval is asked again

- **Answer:** No change. That crash counts one cut-off and wakes the Session.
- **Why:** The design returns approvals to Pending. An ordinary close cannot happen in that window, so closing and reopening spends no cut-off.
- **Source:** `feat/restart-continuation`, batch 1. T8 tests it.

## T2: what finishing a stop does with sent messages

- **Answer:** With no open turn, a root's unsent messages are restored to the Composer, as a Cancel does, and a Subagent's go back to their earlier status. A message already accepted gets an empty Assistant Turn Interrupted (`UserStop`). Queued follow-ups stay held until a new message.
- **Why:** Left Ready, a cancelled prompt would go out with the next message. Left unanswered, it would be sent again after the next cut-off (US-4).
- **Source:** `feat/restart-continuation`, batch 1. Carried by T2, held by T6.

## T10: Subagent cases the plan does not name

- **Answer:** A child that gave up after five cut-offs settles Interrupted and main is woken. A child whose last turn ended by `UserStop` settles Cancelled. A first Assignment with turns but no Assistant Turn counts as cut off, not Cancelled.
- **Why:** A given-up child would otherwise stay unsettled, and a `!` command during a first answer would lose the Assignment (US-5).
- **Source:** `feat/restart-continuation`, batch 1. Carried by T10.

## Accepted limit: a finished `!` command not yet sent

- **Answer:** A `!` command that finished during main's turn waits for the next tool step or message after a restart.
- **Why:** That it was due is held only in memory, and nothing is lost: it is recorded and sent with the next call.
- **Source:** `feat/restart-continuation`, batch 1
