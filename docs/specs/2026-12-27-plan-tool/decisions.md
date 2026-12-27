## T7: Mount the Plan Review beside the Question Prompt

- **Answer:** Keep the View and its tests in miso-ui-views and register the View in miso-ui.
- **Why:** ADR-0025 places Views in their own crate. The application owns focus, mounting and layout.
- **Source:** Approved workspace path correction, batch 2

## T1: Dispatch plan actions through the Provider Call

- **Answer:** Wire the tool through the crate roots. Queue eligible plan calls in start order and let the Agent apply them through Active Choice before turn settlement. Place the handler under agent_loop/plan.rs.
- **Why:** Tool assembly sees only the draft (tool_call_assembly.rs:193–201). The loop owns Active Choice (agent_loop.rs:619–623, active_choice.rs:141–155) and the Provider Call settles turns (provider_call.rs:356–398).
- **Source:** Loop batch 1

## T5: Bound each draft independently of reconnect

- **Answer:** Accept UTF-8 Markdown through 1 MiB inclusive. Preserve externally enlarged files. Close review on reread failure, keep the draft active and resume planning with the tool error. Refresh valid changes for a new decision.
- **Why:** The live review travels in an update. Reconnect also includes history, configuration and child Sessions. The daemon already handles oversized Snapshots.
- **Source:** User agreement after batch 1 review

## T6: Complete handoff on task acceptance

- **Answer:** Submit the path and approved Markdown literally through an internal path. Switch the requester when the new Code Session accepts the task. Show later provider errors in that Session.
- **Why:** Ordinary user submissions parse references and cap input at 32,000 characters. Provider context capacity depends on the selected model.
- **Source:** User agreement after batch 1 review

## T5: Settle failed review reads as tool failures

- **Answer:** Settle the waiting plan call as an ungated failed tool when its draft cannot be reread. Ordinary questions still require an answer or withdrawal.
- **Why:** The tool decider accepts failures on open items (tool_deciders.rs:150–174). Question settlement allows only answers and withdrawals (tool_lifecycle.rs:58–68). The existing failed execution result records the file error without a new log variant.
- **Source:** Loop batch 1, resumed T5

## T6: Treat destination acceptance as the move

- **Answer:** Compare both Session Origins before submitting. Shut down a destination whose first request fails to write. Move the requester after destination acceptance even if the source reports a log failure.
- **Why:** Approval covers one workspace. The destination can start inference as soon as it accepts the turn. Retrying after a source error could start a second build.
- **Source:** Finish review round 1

## T4: Cancel on every manual exit from Plan

- **Answer:** Apply the existing Cancel path when a manual choice or reload leaves Plan for any other Mode.
- **Why:** A call can be waiting for a save or opening its stream before the UI considers the turn busy. Feedback must never continue the turn with the new Mode’s tools.
- **Source:** Finish review round 1

## T7: Keep review text and dismissal available

- **Answer:** Display control characters and literal escape markers distinctly. Let Esc dismiss the displayed review locally if its connection is permanently lost, including after a decision was sent.
- **Why:** A control sequence could obscure the approved text. A lost Agent cannot settle a sent decision.
- **Source:** Finish review round 1

## T7: Compare complete Plan Review frames

- **Answer:** Compare two 80×20 terminal buffers with the clock frozen before testing dismissal.
- **Why:** The View testing rule requires identical repeated draws. Text rows omit styles and trailing cells.
- **Source:** Finish review round 2

## T1: Offer the plan tool in Code and Plan

- **Answer:** Offer the tool in Code and Plan, including configured replacements for those Modes.
- **Why:** The Agent accepts plan actions only in those two Modes. Advertising the tool in a custom Mode invites a call that always fails.
- **Source:** Finish follow-up pass

## T7: Clear the matching review error on retry

- **Answer:** Clear the review’s failure notice when the Agent accepts feedback or a retry to build here. Keep unrelated errors visible.
- **Why:** A stale notice obscures progress in the same Session after a successful retry.
- **Source:** Finish follow-up pass

## T6: Retry the handoff through the daemon command

- **Answer:** Send a second BuildFresh command for the same review with a new request ID and destination channel. Check that the Agent rejects it and the destination receives no instruction.
- **Why:** An ordinary plan decision lacks a destination. Its rejection alone cannot prove that the Agent prevents a second build after a source log failure.
- **Source:** Finish follow-up pass

## T2: Keep the existing path checks

- **Answer:** Leave the repeated path checks in place when returning the draft path and reading or updating its contents.
- **Why:** The extra metadata lookup is cheap. Changing the storage interface to remove it would still allow a concurrent external write.
- **Source:** Finish follow-up pass

## T6: Keep separate tests for log failure and Client movement

- **Answer:** Keep the Agent test for a source log failure and the two-Client daemon test for moving the requester.
- **Why:** The Agent fixture captures the writer fault handle before startup. Combining these cases would require extra daemon test plumbing to expose that handle.
- **Source:** Finish follow-up pass
