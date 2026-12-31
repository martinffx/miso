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

## F7: a finished `!` command not yet sent

- **Answer:** A `!` command that ended main's turn at a tool step is sent again after a restart. It counts no cut-off, as a queued message does not. A command that a restart interrupted starts no call; it goes with the next one. One that finished while the turn was still open goes with the next tool step. One that finished while main was idle, and waits behind another command, waits for the next message.
- **Why:** In the first case main's own work had stopped for it. In the last, only the reply to the command is late, and the log cannot tell it from a cancelled answer.
- **Accepted limit:** A reply to a `!` command that leaving Plan Mode or dismissing a plan ended before its first event is asked for again when the Session is next opened. The log cannot tell it from one that no call took, and the command does not run again.
- **Source:** `feat/restart-continuation`, PR 1 review round 2.

## T5: leaving Plan Mode, dismissing a plan or a reload that leaves it

- **Answer:** These end main's turn but not its Subagents, so `Stopped` is saved first and lifted again once the turn has ended. Cancel and `/clear` keep it. A Delegated Result being sent to the model also lifts a stop.
- **Why:** Otherwise a restart would drop the Subagents that were still meant to run, and end the answer to their results as cancelled (US-1, US-5). A cancelled Subagent's result never starts a call, so a real Cancel is not lifted this way.
- **Accepted limit:** A crash while such an exit is still ending its tools settles the running Subagents Cancelled.
- **Source:** `feat/restart-continuation`, batch 1 review. Carried by T5.

## T5: a message sent after a Cancel, then a restart

- **Answer:** A new User Turn or an opened Assignment lifts `Stopped`. This widens the design's "the next message sent to the model". After the restart, a follow-up queued before the Cancel stays held until the next new message.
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
- **Accepted limit:** When the fifth cut-off ends the turn, a running call records a plain interruption, so only a Stopped Reply carries it and other Providers are told nothing about it. A removed Mode loses nothing, since recovery records the restart before the Mode is checked.
- **Source:** `feat/restart-continuation`, batch 2 review.

## T7: the Mode of a message that is not Ready yet

- **Answer:** The Mode is logged with the batch that first holds the message, and a message that was only `Pending` counts as work to continue and to wake.
- **Why:** Such a message is sent by itself after a restart, and went out in the default Mode with `write` offered. One whose files were still loading returns to the Composer, so it needs nothing.
- **Source:** `feat/restart-continuation`, batch 2 review.

## F1: a message queued before the first event of a reply

- **Answer:** The reply is placed ahead of every User Turn its call did not take, as it already is for Delegated Results. A result behind a message that still loads waits for it, and one call takes both. If Miso stops during the load, the result waits for the next message.
- **Why:** Recovery read such a message as answered and never sent it again, and the model read an answer to one message as an answer to both.
- **Source:** `feat/restart-continuation`, PR 1 review round 2.

## F2: `miso -p` with no Daemon on a Session with work to continue

- **Answer:** The in-process Server refuses to open it, before anything is written or started. The error names `miso --resume`.
- **Why:** Opening it restarted the work, and the refused run's stop then ended that work for good.
- **Source:** `feat/restart-continuation`, PR 1 review round 2.

## F8: a `!` command when the log cannot be written

- **Answer:** It runs. Only the model's calls wait for their start to be saved.
- **Why:** It is never rerun, so an unsaved start cannot repeat it.
- **Source:** `feat/restart-continuation`, PR 1 review round 2.

## F9: the way out after a failed log write

- **Answer:** The refused call says to close the Session in every Miso and open it again. The live error's text does not change.
- **Why:** Clients recognise that error by its exact text.
- **Source:** `feat/restart-continuation`, PR 1 review round 2.

## F23: the Session Log still has no format marker

- **Answer:** Kept. The comment names the three new variants and now reconsiders only on a change that breaks reading older logs.
- **Why:** The branch only adds variants, and logs without them load unchanged.
- **Source:** `feat/restart-continuation`, PR 1 review round 2.

## F37: a Pending message of a stopped Session

- **Answer:** Accepted limit. If it loads files, it is sent once they load.
- **Why:** A message is Pending only between two log batches of the step that accepts it, and a new message resets the count and lifts a stop. The result is that the user's own unsent message is sent; no cancelled work comes back and no effect repeats.
- **Source:** `feat/restart-continuation`, PR 1 review round 2.

## F38: a reload that leaves Plan Mode

- **Answer:** The plan turn ends before the new Mode is logged.
- **Why:** The other order could continue a plan turn in a Mode that can write.
- **Source:** `feat/restart-continuation`, PR 1 review round 2.

## F5: how long a new Daemon waits for the old one's lock

- **Superseded** by "T9/F5: a stopping Daemon logged what its own stop ended" below: there is no runtime grace on such a stop.
- **Answer:** The runtime grace plus one second, from one shared constant.
- **Why:** Both were 1 s, so `/restart` could leave no Daemon running.
- **Source:** `feat/restart-continuation`, PR 1 review round 2.

## F12: what `Command::Shutdown` does

- **Answer:** It ends an open turn for good and keeps unanswered messages queued. Only the in-process Server sends it.
- **Why:** The old text said the work may continue, which is true only when the process ends without the command.
- **Source:** `feat/restart-continuation`, PR 1 review round 2.

## PR 1 review, round 1: the screening helper blocked a line in `src/main.rs`

- **Answer:** The line is a test placeholder. The round was voided and run again from the start, with the screening rule in each prompt and a list of lines to leave out. The helper was not changed.
- **Why:** The review skill stops the whole review on a block and has no exception for a false alarm. None of the left-out lines is in this PR's diff.
- **Source:** `feat/restart-continuation`, PR 1 review round 1.

## T9/F5: a stopping Daemon logged what its own stop ended

- **Answer:** On a signal or a Client's `shutdown`, the Daemon first closes every Session Log: queued commits are written (at most 1 s) and a later commit never returns. It then kills the process groups, sends each `claude` a SIGTERM and exits with its runtime still running and its Clients still connected. `miso -p` does the same only when its ordered stop runs out of time. This replaces T9's "end the runtime with a short grace before the sweep". It supersedes F5: a new Daemon waits for the lock for that write limit plus one second, still from one shared constant.
- **Why:** Ending the runtime cancels tasks while a loop may still be polled. A cancelled tool was logged as failed, a dropped answer as a provider failure (so the turn never continued), and a loading message as withdrawn. In a stress run of the two shell stop tests they failed in 9 of 400 runs before and 0 of 2587 after. A new test compares the log before and after the stop; it fails without the gate. `claude` needs the signal because its closed pipes do not stop it: on 2.1.358, against a fake model, it took 47 s of a 47 s answer without one and ended in 0.1 s with one. It is a SIGTERM and not the group sweep's SIGKILL, which can lose a login it has just refreshed.
- **Accepted limit:** The stop does not wait for `claude`, so one that ignores the SIGTERM is not killed. A `kill -9` or SIGQUIT of Miso sends no signal, so `claude` finishes the answer it is writing. No tool runs again, since Miso runs them. The stop runs no clean-up, so a Sandboxed call's private temp dir, the temporary file of a `write` or `edit` in progress, and a login refreshed but not yet saved are left as a crash leaves them.
- **Source:** `feat/restart-continuation`, PR 1 gate after review round 2.

## F22: work cut off by v0.1.0, whose log holds no Mode

- **Answer:** It is ended when the Session is opened, through the same path as a Mode that no longer exists: an open turn ends Interrupted, the Session is `Stopped`, and an error says an older Miso did not record the Mode. A message queued behind an open turn is held until the next message. With no open turn, unsent messages are marked done. Waiting approvals, questions and plan reviews are cancelled. This replaces "opening one that still holds a cut-off turn continues it" in `plan.json` and design.md's "opening one by hand continues its cut-off work".
- **Why:** v0.1.0 was published on 2026-12-30 and logs no Mode, so "no released log format is affected" was false. Its stop leaves the turn open, and the work then continued in the Saved Default. There `write` and `edit` are offered and never ask, so a plan turn could change files. The log cannot settle it: Plan Mode entered with Shift-Tab leaves no trace, and an active plan can outlive Plan Mode.
- **Accepted limit:** One lost continuation per Session cut off during the upgrade, in Code Mode too. v0.1.0 itself would have sent a queued message. It does not recur, since every later message or Provider Call logs its Mode. With a turn open, a Pending message that still loads files is sent once they load, as in F37.
- **Carried by:** T10 settles a Subagent whose log holds no Mode Interrupted, logs a Subagent's Mode at launch, and wakes an idle main only in its logged Mode.
- **Source:** `feat/restart-continuation`, PR 1 follow-up pass.

## Q3: a call the Decision Model left to the user, then a restart

- **Answer:** It passes the gate again. With Auto Approval on, the Decision Model reviews it again and may now approve it.
- **Why:** The design's recovery table and ADR-0016's amendment say so. The user had decided nothing, and Auto Approval hands this decision to the model. Keeping the earlier escalation would need new stored state.
- **Source:** `feat/restart-continuation`, PR 1 follow-up pass

## F10: `continue_cut_off_turn` skips a Pending call that holds canonical arguments

- **Answer:** Kept, though recovery never leaves such a call.
- **Why:** The tests of `Action::ToolResponse` start a loop on one, and no other state accepts that action. Two earlier issues decided to keep the action (miso-p2w, miso-qk46.80). If it is ever removed, remove this filter too.
- **Source:** `feat/restart-continuation`, PR 1 follow-up pass

## F13, F16, G6, Q2: left as they are

- **Answer:** The glossary's clause on a Subagent's first Assignment and the rules behind it stay, and T10 must make them true. The binary test of the `miso -p` refusal stays. A Snapshot taken while a plan exit ends its tools can hold the stop's sequence number without the stop.
- **Why:** PR 2 would put the clause back. Only the binary test checks the exit code and output of that refusal. The lift that follows the stop corrects the Snapshot, and no Client reads the field in PR 1.
- **Source:** `feat/restart-continuation`, PR 1 follow-up pass

## T10: what the settled design left open

- **Answer:** An interrupted Delegated Result wakes an idle main, as completed and failed ones do. Recovery selects an imported result for main only when main's log holds a Mode. Results of continued Subagents do not wake a main that is held, or that is not running in its logged Mode. Opening a root whose only unfinished work is a Subagent's, in a Mode that is gone, ends nothing of main's. A message sent to a continued Subagent while its provider is still being resolved is held until that Assignment ends.
- **Why:** A result must never be lost, and main must never answer in another Mode than the one it recorded. A message in that short window is handled as for a Subagent that is being restarted.
- **Source:** `feat/restart-continuation-subagents`, T10

## T11: what the settled design left open

- **Answer:** A message to a Subagent lifts the root's stop as the record of it is folded, as a new User Turn does, rather than by a `lift_stop` event of its own. It lifts a given up root too, as `lift_stop` would, and also when the message then is not delivered. A parked Subagent that is closed while a `!` command runs in it stays open: the command is cancelled and logs nothing, so recovery records it Interrupted.
- **Why:** One commit cannot leave the message on disk without the lift. The design keeps a parked Subagent open with nothing cancelled or interrupted in its log.
- **Source:** `feat/restart-continuation-subagents`, T11

## T10, T11 review: Subagents with nothing left to send, loading messages and waking main

- **Answer:** Recovery settles a Subagent's open Assignment that has nothing left to send: Completed when its last answer finished and every message is answered, otherwise Interrupted, which wakes main. This covers a `!` command a restart interrupted and a turn a provider failure ended. A message still loading files stays in the Subagent, which loads and sends it; only a root's returns to the Composer. Results of continued Subagents stop waiting once the user messages any Subagent, as well as when main next calls its model.
- **Why:** Cancelled would say the user stopped the work, and main would not react (US-5). Nobody can reach text restored in a Subagent, while main shows the message as delivered (US-2). A message to a Subagent already lifts main's hold, and main always reacts to its result (ADR-0020).
- **Accepted limits:** A provider failure cut off before its Assignment settled is reported Interrupted, without its error text. A Client's Cancel of a Subagent whose provider is still being resolved stops it, whatever turn it names, but is answered "turn moved", as for a Subagent being restarted. A message to a Subagent after a crash in the middle of a Cancel also releases main's queued follow-up.
- **Source:** `feat/restart-continuation-subagents`, review

## T7/F22/T10 review: main's Mode is gone or was never logged

- **Answer:** `Continuation` gains `NoMode`, which replaces `Stopped` in T7 and F22. It holds and lifts as `Stopped` does, but main's Subagents go on. It is also set when only Subagents have work. Results on their way to main go back to waiting, and an error is shown only when a turn or message of main's was ended. Whether results of continued Subagents wake main is read from this state, not from a flag in the loop.
- **Why:** `Stopped` made a second restart cancel Subagents nobody had stopped. `GivenUp` would show the "5 restarts" text, which would be untrue.
- **Source:** `feat/restart-continuation-subagents`, review

## T10 review: a result that waits and a prompt

- **Answer:** A waiting result does not make a Session busy for `miso -p`. An open prompt waits for one only while the root is not held.
- **Why:** The next prompt's own call takes it. Otherwise `miso -p --continue` was refused for good, and an ACP prompt open across a restart never ended.
- **Accepted limit:** A crash between a result's import and the call that sends it leaves the result waiting. An ACP prompt open across it lasts until it is cancelled or main next calls its model.
- **Source:** `feat/restart-continuation-subagents`, review

## T10, T11 review: stops, loading messages and the wake query

- **Answer:** A Subagent of a stopped root is recovered as stopped, so a message it had taken is not sent again. A Subagent cut off while only loading a message counts a cut-off. The wake query counts a settled Subagent's result only if main's log holds a Mode.
- **Why:** A cancelled message went out with the next Assignment (US-4). Loading was outside the five-restart limit (US-6). The query must match what opening does.
- **Accepted limit:** After the fifth cut-off the loading message stays for the next Assignment, as after a stop.
- **Source:** `feat/restart-continuation-subagents`, review

## T10 review: a Client that attaches while a continued Subagent is starting

- **Answer:** A Subagent's Feed is announced when it is registered, by its own event, and a continued one registers as soon as its log is open. The root then always sends `ChildStarted`, also for an Assignment it already lists.
- **Why:** The root listed the Assignment from recovery, so it announced nothing, and a Client attached before the Feed existed never followed the Subagent. A repeated `ChildStarted` changes nothing for a Client that follows it already.
- **Accepted limit:** If a Subagent's log cannot be reopened, an attached Client sees it end but keeps its last transcript.
- **Source:** `feat/restart-continuation-subagents`, review

## T10: names and test file

- **Answer:** Going on with a Subagent's Assignment is `continue_assignment` in code. Its tests are in `agent_loop/tests/resume/subagents.rs`, not `subagents/resume_tests.rs` as in `plan.json`.
- **Why:** The glossary keeps Resume for opening a Session. The tests use that module's fixtures.
- **Source:** `feat/restart-continuation-subagents`, review

## PR 2 follow-up pass: left as they are

- **Answer:** The Session Log round-trip test holds only `Stopped`. The scan of the listed Subagents for an open one stays written out twice in `continuation.rs`. The three spawn blocks in `coordinate` stay separate. The wait for a Subagent's approval stays written out in the tests. The Session tests of a Subagent whose log holds no Mode, and of one whose root was stopped, stay.
- **Why:** The round trip pins no spelling, and a loop test reloads a stored `NoMode`. A helper for two uses saves no lines. `TaskEnd::ended` already holds what the spawn blocks share, and no test drives a panicking Subagent, so a slip there would go unseen. The wait is one statement. No other test fails if the Mode-less Subagent stops settling Interrupted in recovery, or if a stopped root's Subagent sends its accepted message again.
- **Source:** `feat/restart-continuation-subagents`, PR 2 follow-up pass

## T12: what the login shell gets, and direnv in bash

- **Answer:** The shell starts with only `HOME`, `USER`, `LOGNAME`, `SHELL`, `LANG`, `TMPDIR` and `XDG_RUNTIME_DIR` of the Daemon's variables. The interactive attempt gets 3 of the 5 seconds, so one that hangs leaves time for the plain login shell. The end of the data is marked, because a background process of a startup file can hold the pipe open.
- **Why:** The Daemon's own environment is that of whichever Client started it, and may belong to another project.
- **Checked by hand (macOS, temporary homes):** zsh loads direnv and mise, and bash loads mise. bash does not load direnv, which runs from `PROMPT_COMMAND`, and `-c` never runs that.
- **Accepted limits:** In bash, a Session woken with no Client misses direnv's variables. `SSH_AUTH_SOCK` is there only if a startup file sets it. fish was not installed, so the script is untested there.
- **Source:** `feat/restart-continuation-wake`, T12

## T14: what the failure table leaves open

- **Answer:** A marker with no Session Log is deleted without a warning. A log that cannot be read, or not by this build, keeps its marker, with a warning. Only a missing Workspace Root counts as "folder gone"; with the Launch Directory gone, the Session is woken in its Workspace Root, as opening it does. A root whose loop failed keeps its marker, as after a crash.
- **Why:** A Session that never logged anything has a marker and nothing to continue. Another build may read the log.
- **Source:** `feat/restart-continuation-wake`, T13 and T14

## T14 review: folders that become Git repositories, and an open that fails

- **Answer:** A woken Session is opened from its Workspace Root, and its login shell still runs in its Launch Directory. The pass waits for a Client's open that is under way and takes the Session up if that open fails. A marker whose log is not found is deleted with a warning, also when the Session never logged anything. This replaces "deleted without a warning" in T14.
- **Why:** After `git init` in a launch subfolder, that folder belongs to another Project, so the Session was never found there. A Client that starts the Daemon opens its Session just as the pass runs, and a failed open left the Session asleep. The design's table says to warn when a Session is gone.
- **Accepted limit:** After `git init` in the Workspace Root itself, the Session is not woken. Its Project key changes, so no open finds its log, by hand either. That is older than this work. Storing the key in the marker would not help, because the open works the key out again from the folder. It has its own issue.
- **Source:** `feat/restart-continuation-wake`, PR 3 review

## T13 review: two Daemons on one config folder

- **Answer:** Accepted limit. With different runtime directories, a Daemon that starts later deletes the markers of the other's idle roots, and of those whose folder it cannot see. Work such a root does afterwards is not woken by itself if its Daemon stops. Opening the Session continues it.
- **Why:** It takes two Daemons, a root that was idle when the second one started, and work cut off with no Client. A folder per runtime directory would leave markers behind when `XDG_RUNTIME_DIR` changes. The log's lock does not cover a new root, which has no log yet. A lock held on each marker is new state for a rare setup.
- **Source:** `feat/restart-continuation-wake`, PR 3 review

## T12 review: the descriptor the login shell writes to

- **Answer:** The script appends to `/dev/fd/23` and first checks that it is still a pipe. It appends because macOS's bash refuses `>` to that path when a startup file sets `noclobber`. It goes on whatever `cd` returns, because a user's own `cd` can change directory and still report failure. The caller has checked that the directory exists.
- **Why:** With descriptor 9, a startup file that runs `exec 9>file` got the whole environment in that file. macOS's bash also closes 3 to 19 when it starts as an interactive login shell, so the interactive attempt never worked there and the plain login shell always answered.
- **Checked by hand:** sh, bash 3.2, zsh and dash on macOS; bash 5.2, dash, zsh 5.9 and fish 3.7 on Linux, also with `noclobber` and a `test` function of the user's. This replaces "the script is untested there" for fish in T12.
- **Accepted limit:** A startup file that puts another pipe on exactly descriptor 23 gets the variables. Of the shells tested, only newer bash lets a startup file do that.
- **Source:** `feat/restart-continuation-wake`, PR 3 review

## T13, T14 review: names and tests

- **Answer:** The code says wake, not resume: `sessions/wake.rs`, `wake_cut_off`, `sessions/wake_tests.rs` and `tests/daemon/wake.rs`, not the names in `plan.json` and design.md. That a marker goes before its root's slot is tested by looking at the marker as soon as the root is gone. The View tests for a waiting prompt and for an error or notice over the given-up text stay.
- **Why:** The glossary keeps Resume for opening a Session. The old test of that order read private state. T15 asks for the prompt test, and only a View test sees that a notice wins over the turn's own state.
- **Source:** `feat/restart-continuation-wake`, PR 3 review

## PR 3 follow-up pass

- **Answer:** The first review's non-blocking findings were settled with the blocking ones, in the entries above, and the second review's were all fixed. Nothing else was left as it is.
- **Source:** `feat/restart-continuation-wake`, PR 3 review
