# Decisions

Corrections to `plan.json`, approved at Start, then every Unattended Decision of the run.

## T1: a match site is missing from the file list

- **Answer:** `crates/provider/claude/src/claude_agent/events/tests.rs` also changes. It destructures `ProviderError::Api` in full, so it needs `..`. Any task may make edits outside its list that the compiler forces.
- **Why:** lines 274 and 298.
- **Source:** Start

## T2: the plan does not say what a `retry-after` over 5 minutes does to other calls

- **Answer:** it fails that call and sets no shared pause.
- **Why:** other calls would otherwise wait longer than the limit allows (US-1).
- **Source:** Start

## T3: `Work::stop` reverts child results before it looks at the stop point

- **Answer:** read whether a Delegated Result delivery is unanswered before that revert. Test a delivery that steered a turn as well as one that woke an idle main.
- **Why:** `crates/agent/loop/src/agent_loop/work.rs`, first line of `stop`; ac410b92 landed after the plan was written.
- **Source:** Start

## T6: a delivery does not always read as Idle

- **Answer:** a delivery that steered a turn reads as `Streaming`; one that woke an idle main reads as Idle. Esc and the Activity Row handle both.
- **Why:** `SessionTurn::of` calls `is_result_steering` since ac410b92.
- **Source:** Start

## T9: a second test file is at 996 lines

- **Answer:** `crates/daemon/server/src/host/tests.rs` is as full as `factory/tests.rs`. Both build the wrapped provider through a helper in `crates/daemon/server/src/test_support.rs`.
- **Why:** the 1000-line limit (ADR-0003).
- **Source:** Start

## T9: the end-to-end check is "by hand"

- **Answer:** the run does it in tmux against a local server, with temporary config, data and socket paths.
- **Why:** the same steps and outcomes, observed on the real binary.
- **Source:** Start

## T3: does a message sent during a wait go behind the reply in the Session?

- **Answer:** no production change. "Goes after the reply" means it is sent after the reply: it is not added to the waiting call. It stays recorded ahead of that reply, as any message sent before a reply begins does today. The T3 test checks when it is sent and does not pin where the reply sits. `miso-gcx3` already tracks the order.
- **Why:** nothing moves a Ready User Turn when it is selected (`crates/core/src/types/user_turn.rs`), and three tests in `crates/daemon/server/src/wire_tests/closing_message.rs` pin the order for every provider. Changing it would break "queued messages work as now" and "claude-agent is untouched". Both HTTP builders close such a prompt with a user message, so no request is malformed.
- **Cost:** a wait makes this order more likely, and the model may overlook the second message.
- **Source:** batch 1
