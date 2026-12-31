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

## T5: leaving Plan Mode, dismissing a plan or a reload that leaves it

- **Answer:** These end main's turn but not its Subagents, so `Stopped` is saved first and lifted again once the turn has ended. Cancel and `/clear` keep it. A Delegated Result being sent to the model also lifts a stop.
- **Why:** Otherwise a restart would drop the Subagents that were still meant to run, and end the answer to their results as cancelled (US-1, US-5). A cancelled Subagent's result never starts a call, so a real Cancel is not lifted this way.
- **Accepted limit:** A crash while such an exit is still ending its tools settles the running Subagents Cancelled.
- **Source:** `feat/restart-continuation`, batch 1 review. Carried by T5.

## T5: a message sent after a Cancel, then a restart

- **Answer:** A new User Turn or an opened Assignment lifts `Stopped`. This widens the design's "the next message sent to the model". A follow-up queued before the Cancel stays held until the next new message.
- **Why:** US-2 says a queued follow-up is sent. The log's order tells the two cases apart.
- **Source:** `feat/restart-continuation`, batch 1 review. Carried by T5.

## T1/T15: telling a given-up Session from a stopped one

- **Answer:** `Continuation` gains `GivenUp`, set by the fifth cut-off. It holds and lifts like `Stopped`. T15's text and T10's rule read it.
- **Why:** `/clear` also leaves `Stopped` with a turn ended by `Restart`, so T15 as planned would show "Stopped after 5 restarts" for cleared Sessions.
- **Source:** `feat/restart-continuation`, batch 1 review. Carried by the T5 fix.

## T8, T10, T11: who is stopping a Subagent

- **Answer:** The coordinator says whether a child is stopped (main's Cancel, `/clear`, the model's `subagent stop`) or closed (the root closing). A stopped child logs `Stopped` first, also with no turns yet. A closed one logs no stop: a running child settles Cancelled as today, and a parked one keeps its turn and Assignment open. An unsettled child that is itself `Stopped` settles Cancelled. A child whose coordinator is gone exits without settling. Delivering the user's stop to a child does not clear the root's `Stopped`.
- **Why:** Both kinds of end use the same Cancel today, so a user's Cancel of a new Subagent logged nothing. A signal or `/restart` ends the process without commands, so running work already logs no ending.
- **Source:** `feat/restart-continuation`, batch 1 review. Carried by T11, with the `Stopped` child rule in T10.

## T8: a Daemon stop with a Client attached to a parked root

- **Answer:** Dropping the Client's seat must not let the parked root end its turn before the process exits. T8 covers this with a SIGTERM test.
- **Why:** That close logs the turn Interrupted, so the approval would not be asked again (US-4).
- **Source:** `feat/restart-continuation`, batch 1 review. Carried by T8.

## T7: when the Mode is logged, and what a removed Mode leaves

- **Answer:** The Mode is also logged when a message is queued. When a cut-off turn's Mode no longer exists, the turn ends Interrupted, the Session is `Stopped`, unsent messages are marked done, and an error names the Mode.
- **Why:** A message queued in Plan Mode before the first Provider Call was otherwise sent in the default Mode. `GivenUp` would show the "5 restarts" text, which would be untrue.
- **Source:** `feat/restart-continuation`, batch 2. T10 decides what the root's Subagents do then.

## T16: ADRs the plan does not list

- **Answer:** T16 also amends ADR-0016 ("crash recovery cancels every waiting call") and ADR-0017 decision 3 (in-flight calls need a new Provider Call).
- **Why:** Both became untrue when roots started continuing cut-off calls through the gate.
- **Source:** `feat/restart-continuation`, batch 2 review. Carried by T16.

## T3/T6: a message is queued when a running call is cut off

- **Answer:** The call records that a restart interrupted it (`ToolResult::InterruptedByRestart`), and projects with the design's text however its turn ends. A tool boundary then follows, so the queued message or result goes with the first Provider Call. This replaces T3's "in a turn that is not Interrupted".
- **Why:** Ending the turn for the queued message made it Interrupted, and most Providers then told the model nothing about the call (US-3). Send Now also interrupts calls without a restart, so the turn cannot carry the fact.
- **Accepted limit:** When the fifth cut-off or a removed Mode ends the turn, the model is not told about the last running call. The design promises the text only for a turn that continues.
- **Source:** `feat/restart-continuation`, batch 2 review.

## T7: the Mode of a message that is not Ready yet

- **Answer:** The Mode is logged with the batch that first holds the message, and a message that was only `Pending` counts as work to continue and to wake.
- **Why:** Such a message is sent by itself after a restart, and went out in the default Mode with `write` offered. One whose files were still loading returns to the Composer, so it needs nothing.
- **Source:** `feat/restart-continuation`, batch 2 review.
