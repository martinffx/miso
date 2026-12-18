# Unattended Decisions

Contradictions the unattended run settled without asking. Each stays within the approved design.

## T1: the ACP SDK makes every JSON object in Miso keep insertion order

`agent-client-protocol` and its schema crate require `serde_json` with `preserve_order` and `raw_value`, and Cargo turns these on for the whole binary. Keys used to be sorted, and `serde_json::Value` is now larger.

- **Answer:** Keep the pinned SDK. Sort the keys of a skill call's stored arguments, whose text is sent to the Provider. Box the approval in `ToolGate` and the message in `Signal::Gate`, which Clippy now finds too large. Accept the new order everywhere else: tool schemas, the skill list and tool outputs change once and then stay the same on every run, so the first call after upgrading misses the prompt cache. When arguments break several schema rules, a different one may be reported first.
- **Why:** Neither crate can be built without the features, and every SDK release since 0.15.0 has them. No `HashMap` is turned into JSON, so nothing varies between runs. Existing logs keep their stored bytes. `mixed_skill_preparation_preserves_order_and_repeated_invocations` failed until the skill arguments were sorted. Boxing follows the shell sandbox decision for `ShellApproval.justification`.
- **Source:** Loop batch 1

## T3: v4 records must be listed, but store no Launch Directory

The plan lists unimported v4 and v5 records with their Launch Directory. A v4 record stores no origin.

- **Answer:** A list for one directory gives that Project's v4 records the asker's origin, as `--continue` and resume already do. A list of every Project leaves v4 records out with a warning. Zed's thread import asks without a directory, so it will not show a v4 Session until that Session has been opened once from its directory.
- **Why:** The per-Session context spec gives a v4 record the current launch origin. Without a directory there is none to give, and a guess would become permanent when the Session is first opened and imported. Making the field optional would change the agreed call.
- **Source:** Loop batch 1

## T3: one refused file hid the rest of its Project

`session_files` fails on the first symlink, which is right for `--continue` but would have hidden every other Session of that Project from a list.

- **Answer:** A list skips the refused file with a warning and goes on. `latest()` and `children()` still fail on it. `latest()` and the list share the probing of one root log.
- **Why:** The design skips an unreadable log, not its Project. Symlinks are still never followed (ADR-0002).
- **Source:** Loop batch 1

## T7: ACP ids are Miso item ids, but two items do not expose theirs

The plan's file list for T7 has no Agent file, and `ResponseItem` and `ReasoningItem` keep their id private to `agent::types`.

- **Answer:** Add a public `id()` to both in `src/agent/types/assistant_turn.rs`, as `ToolItem` already has.
- **Why:** The design makes Miso's item ids the ACP ids, so that live updates and replays agree. Reading the id back through serde would copy every text.
- **Source:** Loop batch 2 (settled by the driver: a missing path in the plan, no design choice)

## T10: matching a prompt by its text has no caller until T19

T10 says that after a fresh Snapshot an unmatched prompt is matched by its item text. A thread attaches only once, before any prompt, until T19 (PR 2) adds attaching again.

- **Answer:** Build and test that rule in T19, where a fresh Snapshot can arrive during a prompt. T10 matches by `request_id` only.
- **Why:** T19 already owns `src/acp/prompt.rs`. The repository's anti-patterns forbid handling a state that cannot occur yet, and none of T10's listed tests covers it.
- **Source:** Loop batch 2 (settled by the driver)

## T9-T15: the Session-following code gets its own file

The plan puts the Replicas in `src/acp/thread.rs`, which reached 475 lines in T9, with four more tasks adding to it.

- **Answer:** `Replicas` moves to `src/acp/replicas.rs`. It is pure, so the split follows the design's line between IO and pure units.
- **Why:** ADR-0003 aims for under 500 lines a file.
- **Source:** Loop batch 2 (settled by the driver)

## T10: two small Agent changes the plan does not list

Matching a user item to its prompt needs the turn and item a log line writes, and the rule for which Subagent results are delivered without new input was written out in two places already.

- **Answer:** Add `TurnHeader::user_items()`, and name the rule once as `RunOutcome::delivers_without_prompt()`, used by the loop, the Session and `acp::prompt`. Behaviour does not change.
- **Why:** If the copies drifted, a prompt would hang or end early. Found by the batch 2 review.
- **Source:** Loop batch 2

## A2, src/acp/convert/approval.rs: `Always allow` refused at the rule limit leaves the call waiting and unasked

- **Answer:** Leave it.
- **Why:** It needs a Session that already holds 256 remembered rules (`ShellRules::with_added`). The call can still be answered in a TUI, and Stop still ends the prompt. Offering the option only when the rules fit would make the request depend on the root's rules for a case that does not happen in practice.
- **Source:** Finish follow-up pass

## P9, src/agent/agent_loop/root_subagents.rs: a result imported during `drain_children` loses its wake

- **Answer:** Filed for the Agent loop. No change in src/acp.
- **Why:** If another Client's Cancel races a Subagent's end while the root is otherwise idle, the result stays Pending with nothing to deliver it, so the prompt waits for the next prompt or Stop. The cause is in the loop, and a guess in `acp::prompt` would hide it.
- **Source:** Finish follow-up pass

## S1, S11, src/client.rs: `Sending` is shareable though one thread writes, and `ask` calls every failure Open

- **Answer:** Filed as one client.rs tidy-up: `Sending(Socket)` with `send(&mut self)` (dropping the client tests that clone it), and `ask` returning the reason for `call` and `list_sessions` to wrap.
- **Why:** Neither changes behaviour or a message, and both are outside src/acp.
- **Source:** Finish follow-up pass

## S4, src/acp/prompt/read.rs `wording`: the preparation failure reasons are worded twice

- **Answer:** Filed: `Display` for `PreparationFailure` in src/agent/protocol.rs, used by acp and ui.
- **Why:** It changes src/ui, which this design keeps unchanged. Both matches are exhaustive, so a new reason fails to compile rather than drifting.
- **Source:** Finish follow-up pass

## S7, V8, src/session_store: a `dyn Fn` picks between two behaviours, and tests call `probe_log` directly

- **Answer:** Filed as one session_store tidy-up: a two-variant enum for a refused file (fail or skip), and the `probe()` test helper reading titles through `SessionStore::list()` while keeping every case.
- **Why:** Neither changes behaviour, and both are outside src/acp.
- **Source:** Finish follow-up pass

## S8, src/acp/tests: taking up a User Turn is written out in several tests

- **Answer:** Leave it.
- **Why:** Most of the copies stop between the steps on purpose. The one true repeat is a block in tests/sessions.rs, and moving it into the harness touches four test files without changing what is tested.
- **Source:** Finish follow-up pass

## S15, src/agent/projection/tests/skill_and_todo_context.rs: a test passes without the sort it was written for

- **Answer:** Leave it.
- **Why:** It still checks that a replayed Session projects the same bytes, which the T1 decision relies on. The sort itself is guarded by `mixed_skill_preparation_preserves_order_and_repeated_invocations`.
- **Source:** Finish follow-up pass

## R2-2, plan.json T10 and T11: the tasks restate the old Prompt lifetime rules

- **Answer:** design.md `Prompt lifetime` is the rule, and it replaces what T10 and T11 restate. plan.json is not edited.
- **Why:** Both tasks are done, and a resumed run reads decisions.md before it selects tasks.
- **Source:** Finish follow-up pass

## R2-3, plan.json T17: a Subagent's waiting calls must be filtered with the root's Auto Approval

- **Answer:** When T17 raises a Subagent's approvals in the editor, `requests::waiting` must read Auto Approval from the root, not from the child.
- **Why:** `Session::auto_approval()` is always false for a Delegated Session (src/agent/types.rs), and every Subagent follows the root's toggle. Reading the child's flag would ask the editor about calls the loop is about to review, which A1 fixed for the root.
- **Source:** Finish follow-up pass (for PR 2)

## R2-4, src/acp/prompt.rs `failed_without_cancel`: an unrelated live error fails a steered prompt

- **Answer:** Leave the code. design.md rule 3 now says that between a steering interrupt and the first event of the queued turn, any live error fails the steered prompt.
- **Why:** The Session is then exactly as it is after a failed stream (DrainThenFail), and a live error names no request. Telling the two apart needs a request id on live errors, which widens the Protocol.
- **Source:** Finish follow-up pass

## R2-7, src/agent/agent_loop/feed_driver.rs: `Scenario::Pair` is close to `Stalled`

- **Answer:** Leave it.
- **Why:** They differ in what the first call says, and the tests that use them read that text.
- **Source:** Finish follow-up pass

## R2-8, src/agent/agent_loop/feed_driver.rs: the driver sends `Closed` when the root's Feed closes

- **Answer:** Leave it.
- **Why:** It sends what a Server sends, so a regression of P1 (acknowledging the last restoration of a root with no turns) shows up as the thread's own failure, not as a panic in the driver.
- **Source:** Finish follow-up pass

## R2-11, src/acp/prompt.rs `errored`: the log-write failure is recognised by its text

- **Answer:** Leave it.
- **Why:** A typed error variant would widen the Protocol. Both sides use the shared constant `LOG_WRITE_FAILED`, so they stay in step.
- **Source:** Finish follow-up pass

## Q1, src/acp/thread/editor.rs `leave_or_decline`: an editor without forms leaves another Client's question unanswered

- **Answer:** Keep it. Without forms, the thread declines only the questions of a turn that took up one of its own prompts. Any other question, such as one a TUI's turn asked or one a loaded Session already holds, is left for a Client that shows it. With no such Client attached, the Session waits at that question, and a prompt sent meanwhile stays queued until Stop, which interrupts the old turn and lets the queued prompt run. design.md `Without editor support` now says so.
- **Why:** Declining would take the answer away from a TUI that shows the question, and a Client cannot tell whether another is attached. Zed advertises forms, so this affects only editors without them. Declining once a prompt of ours queues behind the question would add a handling path for a rare case.
- **Source:** Finish follow-up pass

## T9, V1 and P6, src/acp/replicas.rs: Subagent copies had no reader, and a child delta that did not fold ended the thread

- **Answer:** PR 1 keeps no copy of a Subagent, only which Subagents are unfinished, taken from the Snapshot and the root's `ChildStarted` and `ChildEnded`. A Subagent's own feed is ignored. T17 adds a Replica per Subagent once child threads show them, and there a child delta that does not fold must not end the root's thread.
- **Why:** Nothing in PR 1 reads a child's content (`Replicas::child` was called only from tests), and folding it could end the whole thread when a child was joined mid-turn. The anti-patterns forbid state kept for a later phase.
- **Source:** Finish follow-up pass

## R2-1, src/acp/prompt.rs `stops`: a result fall-back with a Cancel and a Ready prompt behind it

- **Answer:** Filed as miso-ruwf. No change in this PR.
- **Why:** The follow-up implementer saw that `stop()` (work.rs) writes the revert and the interrupt as separate commits and left the guard out. The review of the follow-up fixes corrected this: a Cancel's commits are held for its request and broadcast as one batch (live_session.rs `commit`), so followers do see both in one update and the guard (no result fall-back marks a Ready prompt when the same update interrupts the root's Assistant Turn) would work. It was not applied in this PR because the follow-up pass runs once.
- **Source:** Finish follow-up pass

## PR 2 start: plan file lists name files PR 1 split

- **Answer:** For T16-T21, a task that owns `src/acp/thread.rs`, `src/acp/tests.rs`, `src/acp/convert.rs` or `src/acp/sent.rs` also owns their submodules (`src/acp/thread/`, `src/acp/tests/`, `src/acp/convert/`, `src/acp/sent/`) and the units PR 1 split out of the thread: `src/acp/threads.rs`, `src/acp/replicas.rs` and `src/acp/requests.rs`. T16 lists main's `claude-agent` provider like any other signed-in provider.
- **Why:** PR 1 split those files to stay under the size limit (design.md unit table: threads, replicas, requests). The plan's behaviour and scope are unchanged; only the paths moved. `feat/acp` was rebased onto main, which added the `claude-agent` provider kind.
- **Source:** spec-loop Start, PR 2

## T19 batch review: "reconnect once" means one attempt per lost connection

- **Answer:** Each lost connection gets exactly one reconnect attempt to the same id; if that attempt fails the thread ends and later calls fail. A later drop after a successful reconnect gets its own single attempt.
- **Why:** design.md "Failures" forbids retry loops, not recovery from a second, unrelated Daemon restart. Ending the thread on the second restart of a long session would be worse for the user and adds a counter for no gain.
- **Source:** Batch 4 review, minor 2

## T16 and T19 batch review: known limits left as they are

- **Answer:** No change for: (a) a prompt whose text the Agent rewrote (a Skill or File Reference) is not matched after a gap, so it ends at Stop and its item shows as another Client's; (b) a Cancel or Delegated Result fall-back during a gap ends the prompt as ended early, not cancelled; (c) a refused or failed `/config` read is not repeated for the thread's life, leaving only the active provider's models; (d) a change answered before its update carries the old value, corrected by the `ConfigOptionUpdate` that follows.
- **Why:** each needs a rare coincidence, none hangs or loses work, and (d) heals itself. Fixing any of them adds state the reviewer judged not worth it.
- **Source:** Batch 4 review, minors 3, 5, 6

## Grill session after batch 4 (decided by the user)

- **Confirmed as built:** reconnect is one attempt per lost connection; the provider list is read once per thread; a Stop during a re-attach labelled "ended early" stays a known limit.
- **Correction to known limit (a):** a Skill invocation keeps the editor's text (`UserMessage::with_skill(text, …)`, src/agent/command/submission.rs), so only a File Reference rewrite, if any, can leave a prompt unmatched after a gap.
- **T17:** questions are asked only on the root because the question tool is `RootOnly` (src/tool/catalog.rs); Subagents cannot ask.
- **Changed, Daemon lost:** a running prompt stays open across the reconnect and ends when the recovered turn settles; it fails only if the reconnect fails. Why: ADR-0015 recovery continues the cut-off turn on the new Daemon, so failing the prompt left its reply streaming with no prompt open and Stop in the editor doing nothing. design.md › Failures updated.
- **T18** waits for spike question 4, checked by the user in Zed.
- **Source:** user, grill session

## Keep-prompt-open review: limits left as they are

- **Answer:** After a reconnect, an open prompt with no item in the Snapshot fails with the drop reason, whether or not it was answered (no prompt waits forever). Left: (a) a Cancel in flight at the drop is the Q3 limit again: the prompt ends "ended early", or Stop must be pressed again; (b) an unanswered prompt can be matched by text to another Client's identical new item in the same gap; (c) if the old Daemon is still alive and commits an unanswered prompt after the Snapshot, the editor has already been told it failed. A second drop during the reconnect gets its own attempt (Q1) and is untested.
- **Why:** each needs a coincidence inside a reconnect, none hangs, and fixing them adds state the review judged not worth it.
- **Source:** review of the Q6 change

## T18: build the trust form without the spike (decided by the user)

- **Answer:** Spike question 4 is not run. T18 builds the Trust step's form (design.md › Trust step) to the ACP v1 spec, a form scoped to the unanswered `session/new`, `load` or `resume` request, used only when the editor advertises forms. The Fallback is not built: the client is trusted to show the form as suits its context. An editor that does not advertise forms continues untrusted, as the Trust step already says.
- **Why:** request-scoped elicitation is in the v1 schema with no unstable gate ("tied to a specific JSON-RPC request outside of a session"), and the user's rule is to trust the client to do what is right for its context.
- **Source:** user, after PR 2 batch 4

## T18: "already live elsewhere" has no Protocol signal

- **Answer:** A Trusted answer on `load` or `resume` always adds: "A session that is already open elsewhere, or in another folder, applies it when it next starts." Don't trust says nothing.
- **Why:** `Opened` and `Snapshot` do not say whether a stored Session was already live in another Client, and adding that changes the Protocol, outside T18. The wording is conditional and shows once per folder.
- **Source:** T18 implementer
