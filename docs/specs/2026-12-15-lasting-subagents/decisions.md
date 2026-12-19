# Unattended Decisions

Decisions spec-loop took in the human's place. Review each in the PR.

## T2: a test expects the Agent Row beside a prompt on an 8-row terminal, but the design sizes the prompt first

- **Answer:** The layout rule stays: the prompt is sized before the agent list, which may get no rows. In
  `src/ui/realm/run/tests/child_inspector.rs` (not in T2's file list), the 40x8 assertion now checks that the
  Mode Line stays below the prompt. The test also checks that the Agent Row shows at 24 rows, and that it
  returns once the prompt is answered. The layout unit test that pinned the old "at most half" prompt cap is
  replaced by one that pins the new order.
- **Why:** `measure()` already gives the list no rows at this size in main's view
  (`the_prompt_is_placed_before_the_agent_rows_in_a_short_terminal`), and `design.md` Architecture > UI > Layout
  asks for the same order here. The half cap is the bug `miso-bcxj` reports. The assertion first checked the
  Mode Line, and changed only when the rows moved below it.
- **Source:** Loop batch 1

## PR 1 review: which non-blocking findings to fix

- **Answer:** Fixed: the per-child turn memo is removed; `fit()` loses its zero-room branch; `one_line` and the
  outcome label and style each live in one place; a test pins how far PgUp moves; the docs say Down opens the
  first child; the UI glossary defines Current Run; the `Held` comment says what a width change does.
- **Why:** Each deletes code, restores lost coverage or corrects a doc, with no change in behaviour.
- **Source:** Finish follow-up pass (PR 1)

## `src/ui/views/agent_rows.rs`: a finished child's rendered transcript stays cached while it is viewed

- **Answer:** Left.
- **Why:** At most one is held, it goes when the user leaves the view, and once Subagents last a viewed one can
  run again and reuse it.
- **Source:** Finish follow-up pass (PR 1)

## `src/ui/views/agent_rows.rs`: `a_row_truncates_to_the_width` overlaps a test of `fit()`

- **Answer:** Left; the test stays.
- **Why:** It is the only test of a rebuild when only the width changes, and of a running child at 1 to 5 columns.
- **Source:** Finish follow-up pass (PR 1)

## `src/ui/realm/agents.rs`: a held view keeps its row, not its text, when the terminal's width changes

- **Answer:** The code is left; the comment says so.
- **Why:** Keeping the text would need new scroll state and a new projection interface for a rare case.
- **Source:** Finish follow-up pass (PR 1)

## Agent List: a fresh run shows `0s`, while the working line hides time under one second

- **Answer:** Left.
- **Why:** Elapsed time is a column in the list (`design.md` US-3), so it has a value from the start.
- **Source:** Finish follow-up pass (PR 1)

## T5: the root's child list drops a running copy of a settled Subagent, and its file is not in T5's list

- **Answer:** T5 also changes `LiveState::put_child` in `src/agent/types/live.rs`: a copy is dropped only when the
  listed one has settled the same or a later Assignment.
- **Why:** The plan asks for a restarted Subagent to be seen running again, and `put_child` refuses any unsettled
  copy of a settled child, so without this it never shows.
- **Source:** Loop batch 2

## T6: the plan settles an Assignment from "only turns since the Assignment began", but nothing records where that is

- **Answer:** Opening an Assignment also notes how many Assistant Turns the Session then holds. Settling and recovery
  read only the answers after them. The number is stored beside the Assignment's starting usage, left out when zero.
- **Why:** Assistant Turns are never removed, so the count stays right; User Turns can be (`TurnRemoved`), so an index
  into all turns would not. Old logs need no migration.
- **Source:** Loop batch 2

## T7: the plan keeps `src/agent/subagents/tests.rs` unchanged, but three of its tests build the two maps T7 replaces

- **Answer:** The setup and the one call in those three tests use the new single map. Every assertion is unchanged.
  Approved by the user during the run.
- **Why:** The tests called `deliver_child_command` with both maps, so no single-map version could compile.
- **Source:** Loop batch 3

## T8: a test expects a second launch at limit 1 before anything confirms the first Subagent's result

- **Answer:** The plan's rule stays: an ending Subagent holds its slot until main confirms. The test
  `model_execution_observes_durable_startup_and_completion_releases_capacity` runs without main, so it now sends the
  confirmation itself. Every assertion is kept.
- **Why:** The plan says "Running and ending Subagents use a slot" and "Main confirms every finish". Every way a
  Subagent ends leads to a confirmation or frees the slot, so none is held for ever.
- **Source:** Loop batch 3

## T8: after a drain, who may turn an ending Subagent idle?

- **Answer:** Only a confirmation. A drain refuses held messages; main confirms each result the drain took in, after
  flushing its log. A confirmation that arrives during a drain opens no Assignment. Two tests send the confirmation
  main would; their assertions are kept.
- **Why:** Letting the drain do it opened an Assignment before the previous result was flushed, and a late
  confirmation could hang the drain. Both were reproduced.
- **Source:** Loop batch 3

## T8: a message reaches a new Subagent before the model's first event

- **Answer:** The first Assistant Turn starts when that message is read, so the message steers the open Assignment. A
  stop before the stream opens now always interrupts that turn. This changes `src/agent/agent_loop/work.rs`, which is
  not in T8's file list; `fresh_child_assignment` is untouched.
- **Why:** Holding it told the caller "steered" while the Subagent worked on without it, against `design.md` US-1.
- **Source:** Loop batch 3

## `launch.rs`, `submission.rs`: main's message to a Subagent was read for File References

- **Answer:** Main's message is queued as plain text, Ready at once, in one commit, whether it steers or starts an
  Assignment. Both paths share one function, which also clears a finished Checklist. For T11: the user's messages
  still need `@file` and skill loading, so delivery must say who sent the message; one that needs loading must not
  share a User Turn with main's text, in either order, because the loader reads every item of a turn and a failed
  load removes the whole turn. For T11 and T12: a Subagent's log must not be left with a Pending turn. Either the
  commit that creates it also starts its loading, or T12's recovery settles it; recovery settles Submitting and
  Materializing turns today, not Pending ones, and a second Pending turn is refused.
- **Why:** T9 says "Main's text is plain text"; US-2 gives `@file` to the user's messages only.
- **Source:** Finish review round 1 (PR 2)

## PR 2 follow-up: which non-blocking findings to fix

- **Answer:** Fixed: a tool-call-limit overflow now ends the Assignment though a message is queued; a review bounds each
  message of a User Turn on its own; a stop answers from the Subagent's current state; `/config` accepts
  any limit above 0; a Client's snapshot of a child takes its Session and last seq from one read; a Delegated Result
  names its Assignment. Code that could not run or only repeated something is deleted, the missing restart, usage and
  stored-name tests are added, and the docs match the code. Left: the entries below; a Follow that attaches late to a
  restarted Subagent; a `started` answered before the Subagent's log is flushed; the old error a Client shows until
  a restarted Subagent's first provider call.
- **Why:** Each fix is small or deletes code. Five tests or cases were deleted or merged; for each, another test was
  seen to fail when the behaviour it covered was broken. What is left is rare or cosmetic, or needs new state.
- **Source:** Finish follow-up pass (PR 2)

## `delivery.rs`: a cancelled call's held message still opens an Assignment, and handed-back messages come last

- **Answer:** Left for T11. When main's provider stream fails while its `message` call waits, the message is still
  delivered, and a retry delivers it twice. The form to build: each held message owns who waits for it, either the
  tool call's sender or nobody; one whose sender is closed is dropped when the list is taken; a Child Event reports
  only messages nobody waits for. That replaces the map of waiting calls and the hand-over in main's loop. Settle the
  order in the same change: messages held before the loop stopped reading, then those it handed back, then later ones.
- **Why:** It was built and its tests pass, but in PR 2 only tests would call the plain `deliver` path, so `make lint`
  fails on dead code. Putting handed-back messages first, alone, only moves the wrong order to another rare case; all of
  them reach the Subagent in one User Turn either way.
- **Update:** Done with T11, in PR 3, as described.
- **Source:** Finish follow-up pass (PR 2)

## `delivery.rs`: a failed write of main's log lets an Assignment start before main has the previous result

- **Answer:** The behaviour stays and ADR-0020 records the exception. Held messages are refused, the Subagent becomes
  idle, and a later message can open the next Assignment. After a restart of Miso, main may lack that one result and its
  usage; the Subagent's own log keeps both.
- **Why:** Main's log has already failed and the user has been told. Refusing every message until a restart needs a new
  state for a rare case.
- **Source:** Finish follow-up pass (PR 2)

## `delivery.rs`: a message answered `steered` can still be refused

- **Answer:** Left. `steered` means the running loop was sent the message. If the loop ends without reading it, the
  message is held and opens the next Assignment once main confirms the result. A drain, or a result main could not
  record, refuses it instead, and main's model is not told, because its call has already answered.
- **Why:** Telling it needs a second answer for a finished tool call. A drain is the user's own stop or the end of
  the Session, and a failed log is reported already.
- **Source:** Finish follow-up pass (PR 2)

## `auto_approval.rs`: bounding each message of a User Turn pushed older text out of a review

- **Answer:** In the recent conversation a User Turn is again one entry of the 20, and counts as at most 4,000 of the
  8,000 characters, but all its messages are shown. So a review grows by up to 4,000 characters for each message in a
  turn; one too large for the Decision Model goes to the user. The exception is OpenRouter, which by default shortens
  a prompt too large for a model of 8k context or less; that is older than this PR and filed. Also in this round: the
  read for a Client's snapshot of a finished Subagent makes its log private again (ADR-0002), and ADR-0020 names a
  second result main cannot record: one whose outcome the Subagent's loop could not save.
- **Why:** A review now shows at least what it showed before messages were bounded one by one; 20,000 random Sessions
  were compared. Skipping what does not fit, the suggested fix, still lost a turn's long first message and, behind 20
  short messages, everything older. It would also leave gaps the Decision Model is not told of.
- **Source:** Finish review round 3 (PR 2)

## T11: the plan gives Subagents the skills list, but main already reads the user's text

- **Answer:** Main reads the text once and sends the Skill it names, so a Subagent gets only the agent catalog, which
  keeps `@general` from being read as a file. Built-in commands addressed to a Subagent are refused.
- **Why:** One place reads a submission, and `/clear` can never reach a Subagent's loop.
- **Source:** T11

## T11: text that loads a File Reference or a Skill shares no User Turn with text that does not

- **Answer:** The Subagent's log gets such a turn as Materializing in the commit that creates it, so no Pending turn
  is left by a crash. Two limits stay: a plain message sent while an earlier one still loads can reach the model
  first, and a Subagent whose Agent Definition does not allow `read` or `skill` cannot load them, so that message
  fails as "read failed" or "skill load failed".
- **Why:** A failed load removes its whole turn, which must not take main's text with it. Strict order across a load
  would hold back every later message. A definition's tool list is its author's choice.
- **Source:** T11

## T11: the plan records a stop "the same way" as a message

- **Answer:** A stop the user sends is recorded once, already delivered, when a running Subagent takes it. A stop to
  an idle Subagent, one naming a turn that has ended, and main's own Ctrl-C record nothing.
- **Why:** The Subagent answers the Client itself, so main has no delivery to wait for. Losing the record in a crash
  costs a note, not a message.
- **Source:** T11

## T11: what happens to a message in flight when main is cancelled, cleared or closed

- **Answer:** A message that has not reached the coordinator is refused, and recorded as not delivered, before the
  coordinator is asked to drain. One it already has is answered by the drain. So nothing taken before a Ctrl-C starts
  a Subagent after it. During a provider switch the message goes out, but its reply waits until the switch ends.
- **Why:** The coordinator serves again after a drain, so a message still being flushed would otherwise start a
  Subagent the user has just stopped.
- **Source:** T11

## T11, T12: three smaller choices the batch review asked to record

- **Answer:** A user's message refused for its text alone (blank, too large, an unknown Skill, a built-in command)
  records nothing in main's transcript, as main's own refused input does. A failed delivery does not mark the
  Subagent failed: it is answered to the Client and shown as not delivered. A message the Subagent took but whose
  File Reference was still loading when Miso stopped counts as delivered on reopening, though recovery removes that
  turn; its text stays in main's transcript.
- **Why:** Nothing was sent in the first case, and the Subagent did nothing wrong in the second. The third follows
  the plan's rule (taken means delivered) and keeps T12 to one check.
- **Source:** Batch 4 review

## T16: a Subagent in plan Mode, or whose Agent Definition leaves out `shell`, has no shell tool

- **Answer:** A Subagent's tool registry keeps a second list, the Delegating Session's whole set, that only a User
  Shell Call reads. The model's tools and prompt do not change. A user's File Reference and Skill still follow the
  Agent Definition's list.
- **Why:** The design runs `!cmd` in any Mode, as in main, where a command the user types is not the model's tool
  call. Widening `@file` the same way would change a recorded choice, so it is left.
- **Source:** T16
- **Update:** The second list leaves out the Delegating Session's root-only tools (`subagent`, `question`). A User
  Shell Call needs only `shell`, and a Subagent's registry no longer holds main's `subagent` tool, which formed a
  reference cycle through the Spawn Binding.

## T16: texts and commands held together open one Assignment out of arrival order

- **Answer:** The texts open the Assignment and the commands run at the loop's first look. A crash between opening
  it and taking a command leaves an empty Assignment, settled Interrupted, and the command not delivered.
- **Why:** Keeping both in one order needs a second path through the restart for a case of milliseconds.
- **Source:** T16
- **Update:** The restart answers each command `started` before its loop takes it. A crash in that window can also
  leave the command recorded delivered in main's transcript though it never ran, because reopening checks only
  messages still sending. One main had not yet settled is not delivered on reopening.


## `delivery.rs`: a message that reaches an idle Subagent while its restart opens waits for the whole next Assignment

- **Answer:** Left, with a `review-decision:` comment in `Deliveries::begin_restart`. A user's message or `!cmd`, or
  main's `message` call, that arrives after a restart has begun and before its loop serves is held, and opens the
  Assignment after the one the restart opens, as `a_message_held_while_a_restart_starts_opens_the_next_assignment_once`
  pins. Until then the user's reply waits, so the UI's one awaiting submission locks the Composer in every view; Ctrl-C
  in that Subagent's view, or an interrupt in main, ends the wait. A held `message` call keeps main's turn waiting the
  same way.
- **Why:** The window is one log reopen and provider resolve. From one Client the user cannot reach it alone: their message
  that starts a restart keeps that Client's Composer locked until the Assignment opens. A second attached Client
  (ADR-0015) has its own lock. It needs main's call and the user's Enter inside that
  window, or main sending one Subagent two messages in one response. Taking the message into the opening Assignment
  needs a new hand-over from the restart task to the coordinator, or held state shared with it, and rewrites two tests
  and the order the earlier `delivery.rs` decision set. A Composer lock per agent rewrites the UI's single awaiting
  submission and still leaves the wait.
- **Source:** Finish review round 1 (PR 3)

## R1-14: the Delegated Message's state type took the glossary's Message Delivery name

- **Answer:** Renamed `MessageDelivery` to `DelegatedMessageStatus`, `send_to_subagent` to `deliver_user_input` and
  `send_delivery` to `begin_delivery`. The serialized field stays `delivery`, so the Session Log does not change.
- **Why:** `src/agent/CONTEXT.md` lists "send" as an _Avoid_ word for Message Delivery, which means steered, started,
  held or refused, not a Delegated Message's sending, delivered or not delivered; `<Thing>Status` is the house pattern.
- **Source:** Finish review round 1 (PR 3)


## `delegated_messages.rs`: a blank or over-limit `!cmd` for a Subagent is recorded before it is refused

- **Answer:** Left. Such a command is recorded as sending and settles not delivered, with the coordinator's reason (blank or too large).
- **Why:** Only Miso's UI sends `SubmitShell`, and its Composer refuses a blank or over-limit Shell Draft before sending. Main's own `!cmd` path does not check either. The record left behind is true.
- **Source:** Finish follow-up pass (PR 3)

## `child_run.rs`: `Message` can hold a command, and three places branch on `Sender::UserShellCall`

- **Answer:** Left. `queue_message` refuses a command at run time; `take_message` and the restart route commands before it.
- **Why:** Every caller routes commands first and all three sites are tested. Splitting the command out of `Message` changes the coordinator's held list and the restart for no change in behaviour. Reconsider if a fourth site branches on it.
- **Source:** Finish follow-up pass (PR 3)

## `components/inspector.rs`: the Agent List's key handler and the Composer's `ViewedAgent` live in the inspector component

- **Answer:** Left.
- **Why:** This is about where code lives, not what it does. `composer.rs` is at 686 lines, so `ViewedAgent` would need a new file, and `agent_list_key` and `step_view` would move with their tests. No behaviour changes.
- **Source:** Finish follow-up pass (PR 3)

## Tests: three coverage gaps the PR 3 review named

- **Answer:** Left. No test is added for a message the coordinator holds when main drains (`drains.rs`); reopening a root whose Subagent log is unreadable while a message is sending (`lookup.rs`); or a Composer Picker, a Modal and the Which-key popup in a Subagent's view (`app.rs`).
- **Why:** The coordinator's refusal is pinned by `a_drain_refuses_held_messages_without_waiting_for_a_confirmation` and `a_confirmation_during_a_drain_opens_no_assignment_and_refuses_the_held_message`, and main's side by `a_message_nobody_reports_is_refused_when_the_drain_ends`; in main's loop rig the refusal queues behind the held `Finished`, so a test there would pin the rig's ordering. `a_corrupt_subagent_log_does_not_fail_the_reopen_and_its_message_is_not_delivered` covers the unreadable log. No plan task asks for the Picker, Modal or Which-key frames; the lost Agent with a Subagent in view is now tested.
- **Source:** Finish follow-up pass (PR 3)

## `views/projection/item.rs`: main's transcript names a Delegated Message's target by Agent Definition only

- **Answer:** Left. The card reads `message @explore`, without the Subagent's label.
- **Why:** US-2 asks only for a `subagent` call marked as the user's. Main's model gets both the label and the definition in the note. Adding the label is a wording choice for the human. Reconsider if two Subagents of one definition are common.
- **Source:** Finish follow-up pass (PR 3)

## `delegated_messages.rs`: `Sending::is_empty` exists only for a `debug_assert` in `refresh`

- **Answer:** Left.
- **Why:** The assert is the clear error at the one place the drain's guarantee matters: where `/clear` drops the old receiver. It costs nothing in release builds.
- **Source:** Finish follow-up pass (PR 3)

## `delivery.rs`: the restart's review-decision comment restates its decisions.md entry

- **Answer:** Left. Only its premise is corrected (from one Client).
- **Why:** By contract, a `review-decision:` comment keeps its concern, rationale and reconsider condition beside the code. The decisions.md entry is the record the PR reviews.
- **Source:** Finish follow-up pass (PR 3)

## `components/inspector/tests.rs`: two End tests pass with the test helper `follow()` emptied

- **Answer:** Left. `end_before_the_first_draw_lands_at_the_bottom` and
  `end_after_a_row_key_in_one_batch_reaches_the_next_rows_bottom` stay.
- **Why:** The pass planned to delete them as covered by three other tests, but a check showed those three do not all
  fail when following breaks (emptying `follow()` fails only `end_then_page_up_moves_a_page_even_in_one_wake`;
  emptying `follow_viewed()` fails a different set). Deleting them on that evidence would weaken the suite. They still
  pin that opening a view and a row key land at the bottom.
- **Source:** Finish follow-up pass (PR 3)

## `delegation.rs`: an Assignment is its start plus an optional outcome (miso-h2be)

- **Answer:** Done. The delegation holds the Assignment's start and `outcome: Option<RunOutcome>`; the `AssignmentState` enum, `StoredDelegation` and the two `From` impls are gone. The stored shape is unchanged.
- **Why:** A trial removed 109 lines net with every test passing and no change to the log. The rule the enum carried still holds because only settling sets the outcome and only opening the next Assignment clears it (ADR-0020).
- **Source:** Review fix pass (PR 3)

## `delegated_messages.rs`: `record_stop` writes a stop note the Subagent may refuse

- **Answer:** Left. The note is written once the coordinator has queued the Cancel, so it can say a stop was delivered when the Subagent then refuses it.
- **Why:** The Cancel is checked against main's copy of the Subagent, and the Subagent's own newer Session can answer `TurnMoved`. No state is corrupted, and it needs replica lag. Reconsider if the Subagent's reply should say the stop took effect and become the record's source.
- **Source:** Review fix pass (PR 3)

## Delegated Messages: the record stays delivered, and two Clients' messages are not ordered against each other

- **Answer:** Left. A message the Subagent took stays delivered in main's transcript even when its Assignment is stopped before the model reads it, and it stays queued for the next one. One whose File Reference or Skill was still loading is loaded again by that Assignment. When plain text opens that Assignment, the plain text goes first and the kept message follows in its own call, so main's result is the answer to the kept message. Messages from two Clients to one Subagent reach it in the order the coordinator receives them, which may differ from the order main's log records them.
- **Why:** Delivered means taken, not read or answered. Two Clients sending to the same Subagent at the same moment is rare.
- **Source:** Review fix pass (PR 3)
