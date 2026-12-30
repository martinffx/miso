# Unattended Decisions

## T4: the note is `Option<String>`, but user text on a decision must be parsed once at the boundary

- **Answer:** `Approve.note`, `BuildFresh.note` and `ApprovedPlan.note` are `Option<ApprovalNote>`, and `Revise` carries an `ApprovalNote`. The original contract was `Option<String>` and `Revise(String)`. Blank or over-long text (32,000 characters) is refused as `InvalidParams` and changes nothing. A stored `ApprovedPlan` whose note doesn't parse loads without the note.
- **Views:** the review parses typed text in full before sending. It never drops text that is too long, and keeps the text until its decision is accepted.
- **Why:** ADR-0003 and the Approval Note entry in `crates/agent/CONTEXT.md` require it, and tool approvals already use this type (`crates/core/src/protocol.rs`). One undecodable field makes a Session Log unreadable, so the stored note is read leniently.
- **Checked by:** unchanged wire JSON for valid messages, `InvalidParams` tests in the Client protocol, and a daemon test that a blank Revise leaves the review waiting. That test replaces the Agent-level one, whose input can no longer be built.
- **Source:** `feat/planning`, batch 1 review

## T10: US-3 doesn't say what Enter on an Approve choice does with text typed

- **Answer:** Enter on either Approve choice sends the typed text as the note, in the context that choice names. Blank text sends no note. While an Approve choice is highlighted, `1` and `2` act as Enter on that choice and `3` highlights Revise. While Revise is highlighted, every digit is text. Both Approve rows say `· with this feedback` while text is typed. Shift+Tab is unchanged. After an accepted Revise, the next review starts with no text and Approve highlighted.
- **Why:** US-6 opens a clean-context Session with the user's note, and only this choice can send it there, because Shift+Tab keeps the context. The other prompts already send the note this way (`crates/ui/views/src/prompt.rs`).
- **Source:** `feat/planning`, before batch 2

## T7: escaping every control character makes ordinary plans unreadable

- **Answer:** a tab draws as spaces to the next 4-column stop, CRLF draws as a line end, and one U+FE0F right after an emoji or in a keycap is left out. Every other character that draws nothing stays an escape, including a lone CR, other variation selectors and joiners. Backslashes are not doubled. The original wording was "Control, zero-width and direction characters show as escapes".
- **Why:** escaped tabs and `⚠\u{FE0F}` would fill plans that hold Go code or common emoji, and US-3 needs a readable plan. What stays unseen is the kind of whitespace and at most one style selector per visible emoji, and neither carries readable text. The selector is dropped, not passed through, because the wrap counts `⚠️` as one column and the terminal draws two, which would cut off the end of a row.
- **Checked by:** tests for each case in `crates/ui/components/src/markdown/tests/review.rs`, including that a row of such emoji is never clipped.
- **Source:** `feat/planning`, batch 2

## T7: a highlighted code block leaves out its fence's language word

- **Answer:** the review draws that word on a muted row above the code. Other fence info still shows the block as source. The original wording drew every fence info string as source.
- **Why:** no text the model receives may go unseen, but source for every tagged fence would turn whole numbered lists back into raw Markdown.
- **Source:** `feat/planning`, batch 2 review

## T10: a new review of the same path would bring back old unsent text

- **Answer:** typed text and highlight belong to one approval request. They survive a Refresh, a file that changed on disk and a failed decision. A new request starts at the top of the plan, with no text and Approve highlighted. The original wording kept them for any new review of the same path.
- **Why:** US-3 shows a requested plan from the top with Approve preselected. With old text kept, one Enter could approve with a note written about an earlier plan.
- **Cost:** text typed but not sent is lost when another terminal settles the request.
- **Source:** `feat/planning`, batch 2 review

## T9: an open picker when the review arrives

- **Answer:** it closes, as it does for every other prompt. An earlier commit on this branch kept it open.
- **Why:** nothing asked for it, and a Mode picker opened in Plan Mode came back after approval with Plan still highlighted, so one more Enter would undo the approval.
- **Source:** `feat/planning`, batch 2 review

## T14: a typed `/plan <task>` stays in the Command Picker

- **Answer:** the picker closes, keeping the text, once whitespace follows `/plan`. It doesn't reopen when the space is deleted. Skills and other commands are unchanged.
- **Why:** US-1 submits the typed task. With the picker open, the first Enter didn't send it, and it replaced the task with a Skill when the text appeared in that Skill's description. `@`, paste and Shift+Enter did nothing.
- **Cost:** Esc after the space no longer restores the earlier draft. It acts as it does on any draft.
- **Source:** `feat/planning`, after T14

## T14: a task that is itself a command

- **Answer:** `/plan /clear` is refused with a reason, and the Mode doesn't change.
- **Why:** the Agent would run the command instead of reading it as a task, and `/clear` would drop the Session.
- **Source:** `feat/planning`, T14
