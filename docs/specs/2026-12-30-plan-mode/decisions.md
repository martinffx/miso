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
