# Unattended Decisions

## T4: the note is `Option<String>`, but user text on a decision must be parsed once at the boundary

- **Answer:** `Approve.note`, `BuildFresh.note` and `ApprovedPlan.note` are `Option<ApprovalNote>`, and `Revise` carries an `ApprovalNote`. The original contract was `Option<String>` and `Revise(String)`. Blank or over-long text (32,000 characters) is refused as `InvalidParams` and changes nothing. A stored `ApprovedPlan` whose note doesn't parse loads without the note.
- **Views:** the review parses typed text in full before sending. It never drops text that is too long, and keeps the text until its decision is accepted.
- **Why:** ADR-0003 and the Approval Note entry in `crates/agent/CONTEXT.md` require it, and tool approvals already use this type (`crates/core/src/protocol.rs`). One undecodable field makes a Session Log unreadable, so the stored note is read leniently.
- **Checked by:** unchanged wire JSON for valid messages, `InvalidParams` tests in the Client protocol, and a daemon test that a blank Revise leaves the review waiting. That test replaces the Agent-level one, whose input can no longer be built.
- **Source:** `feat/planning`, batch 1 review

## T10: US-3 doesn't say what Enter on an Approve choice does with text typed

- **Answer:** Enter on either Approve choice sends the typed text as the note, in the context that choice names. Blank text sends no note. While an Approve choice is highlighted, `1` and `2` act as Enter on that choice and `3` highlights Revise (digits: superseded below). While Revise is highlighted, every digit is text. Both Approve rows say `· with this feedback` while text is typed. Shift+Tab is unchanged. After an accepted Revise, the next review starts with no text and Approve highlighted.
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

## T10: a digit could approve with unfinished feedback

- **Answer:** digits decide only while no text is typed and after the one-second wait; before it they only restart the wait (an early `3`: superseded below). While text is typed, a character or paste on an Approve choice goes into the text and highlights Revise (the condition that text is typed: superseded below). Up and Down move through the text's rows first; Up leaves only from the first row, and leaving typed text starts the wait again. This supersedes the digit part of T10.
- **Why:** with text typed, Up then a digit built at once with a half-written note. Letters return to the text so that fixing a word and pressing Enter can only send a Revise. The cost: a deliberate type, Up, Enter needs a one-second pause.
- **Source:** Resolver, whole-branch review round 1

## T10: Esc with typed text

- **Answer:** one Esc or Ctrl+C dismisses the review on any choice and drops the typed text.
- **Why:** US-3 says Esc closes the review, the mock-up dismisses while typing and the footer says so. Esc can't build anything, so the only loss is unsent text.
- **Source:** Resolver, whole-branch review round 1

## T2: `write` over an unapproved draft

- **Answer:** `write` replaces the active draft whatever the topic. Known limit.
- **Why:** the agreed rule ignores `topic` for an active draft, and US-2 keeps one file across re-entry. A new file for a reworded topic would split a plan and lose its change marks.
- **Source:** Resolver, whole-branch review round 1

## T4: Approve with an unreadable draft

- **Answer:** unchanged. The review closes, the draft stays active and planning resumes with the error; a typed note isn't sent.
- **Why:** the user agreed to this rule (`docs/specs/2026-12-27-plan-tool/decisions.md`, T5), and the harm is small: nothing is built and the failed call shows its error.
- **Source:** Resolver, whole-branch review round 1

## T6: a cancelled build could be sent without the person

- **Answer:** only a Cancel records a plan turn (superseded below), and it goes only with a call that also takes a Ready User Turn, so a `!` command, its follow-up calls and a restart never send it. It ends no Assistant Turn. A plan turn a crash or a failed call left unsent returns to Ready, like a typed prompt, so a resumed Session starts the build (superseded below).
- **Why:** the person stopped that build. One they didn't stop was approved, and the Daemon resumes running work without asking (ADR-0015) (superseded below).
- **Source:** Resolver, whole-branch review round 1

## T10: long typed text pushed the plan off the screen

- **Answer:** the text takes its first row plus at most a third of the frame's height, then scrolls with the cursor.
- **Why:** the choices are laid out first, so the cap only gives rows back to the plan.
- **Source:** Resolver, whole-branch review round 1

## T7: emphasis marks inside names, globs and paths were dropped

- **Answer:** ordinary `**bold**` is drawn without its marks. Every other emphasis mark (`*`, `_`, `__`, `~`, `~~`) stays as typed, `~~` text struck through and a single `~` unstyled. `**` marks stay where an ASCII letter or digit touches them from outside, or the text ends in `/` or starts with a quote, a comma or closing punctuation, or where both marks stand before a slash, as in `**/*.ts,**/*.tsx`. No block falls back to source because of emphasis. This adds to the other T7 entries and covers strikethrough.
- **Why:** no text the model receives may go unseen, and visible `**` would mark nearly every list item while single marks rarely appear. A visible `~~` shows a struck step even where the terminal can't strike text.
- **Source:** Resolver, whole-branch review round 1

## T10: typing with an Approve choice highlighted was lost, and a later Enter approved

- **Answer:** on an Approve choice with no text typed, `1` and `2` decide and `3` highlights Revise. Every other editing key and every paste go into the text and highlight Revise, on any choice, before or after the wait. ↑/↓ and Home/End keep their own meaning. Until the one-second wait is over, every key except those that scroll starts it again, and Enter needs it over on Revise too. This supersedes, in "T10: a digit could approve with unfinished feedback", the early `3` and the condition that text is typed. Its rules for an early `1` or `2`, for ↑/↓ and for leaving typed text stay.
- **Why:** ignored keys left Approve highlighted under someone who was writing. "step 2 is wrong" approved at the `2`, an early `3` and the words after it vanished, and Backspace didn't change a note that Enter then sent. The mock-up ignores letters on an Approve choice; US-3 doesn't mention them.
- **Cost:** someone who types without a pause from the moment the review opens has to pause for a second before Enter counts. `1` or `2` as the first key after the wait still decides.
- **Source:** Resolver, whole-branch review round 2

## T6: a plan that didn't reach the model was sent without the person

- **Answer:** a plan turn that didn't reach the model waits as Recorded, whether the user cancelled the build, its first call failed or Miso stopped. Only the user's next message sends it, in the Session's Mode at that moment. This supersedes, in "T6: a cancelled build could be sent without the person", the rules that only a Cancel records a plan turn and that a crash or failed call returns it to Ready. The rest stands. (Superseded for a restart: see "A restart continues a cut-off build".)
- **Why:** a resumed Session opens in the Saved Default Mode, so with Plan saved the build went out in Plan Mode with nobody asking. After a failed call, Esc on a `!` command started the build, and a message with a File Reference went after the plan instead of with it. A turn cut off after its first event also waits after a restart: continuing one was never built.
- **Cost:** after a restart before the model's first event, the Session is idle under "Plan approved" until the user writes. usage.md says so. (Superseded, with the sentence above on a turn cut off after its first event: see "A restart continues a cut-off build".)
- **Source:** Resolver, whole-branch review round 2

## Review findings left as they are

- **B1** (Approve closes the review on an unreadable draft): the user agreed to the rule in `docs/specs/2026-12-27-plan-tool/decisions.md`, T5.
- **B2** (a message queued before the review stays in the planning Session on Approve and clear context): predates this branch; tracker issue `miso-7ois`.
- **H6** (a format case sits in `golden_tests.rs`): `log_tests.rs` is at 995 lines.
- **F6, F7, I2** (a late terminal reply, or a second signal or a panic while the editor runs): no reachable trigger, or no fix that would run.
- **C5** (two failed plan edits fold into one card): the existing rule for every tool.
- **G8** (the Shift+Tab hint shows with no text): the design and mock-up show the hint always.
- **Source:** Resolver, whole-branch review round 1

## Review findings left as they are, round 2

- **L3** (the note of an approval that keeps the conversation can leave Auto Approval's view late in a build): the same window as every other approval note; ADR-0016 says so.
- **M1** (overlapping hand-over tests can leave the test binary ignoring Ctrl-C): tests only, until the process ends.
- **L4** (elapsed time counts from the approval of a plan that waited): any unsent message does the same.
- **Source:** Resolver, whole-branch review round 2

## Follow-up pass: leftovers

- **Fixed:** a missing `$EDITOR` says "could not start NAME (code 127): check $VISUAL and $EDITOR" (US-4 asks the review to say why).
- **Tracker issues, both older than this branch:** ACP thread titles of a clean-context build show the plan's path (`miso-s1t9`); table widths ignore halfwidth katakana sound marks (`miso-ihv2`).
- **Left as it is, the highlight cache searches linearly:** it takes about 40,000 distinct fences before it shows.
- **Left as it is, tuirealm's `stop()` doesn't join the old listener:** at most one key is lost in the first moments after the editor, and it is never acted on.
- **Left as it is, `/yolo` in a root with no turns restarts its followers:** the terminal reattaches at once, and a pending review needs a turn.
- **Left as it is, `build::start` doesn't check for a refused Yolo or Auto Approval change:** the setting can only stay off, and the Session says why for Auto Approval.
- **Left as it is, a rejected File Reference restores a `/plan` task without `/plan`:** the Mode is already Plan.
- **Left as it is, an `$EDITOR` with shell operators may outlive a killed Miso:** its text is kept.
- **Left as it is, `log.rs` has 982 lines:** it is under the 1000-line limit.
- **Left as it is, the storybook proposal says "feedback":** it is the user's own design record.
- **Source:** Resolver, follow-up pass

## Review round 3

- **Fixed, a prompt from an editor was never answered:** a plan or `!` command turn that goes back to Recorded now ends the prompts Ready behind it, as one that goes back to the queue does.
- **Reworded, "never sends it":** a `!` command, a Subagent result or a restart does not send a waiting plan on its own; a message already queued behind the build takes it along.
- **Amended, ADR-0015:** a turn cut off after its first event is not continued, and an Approved Plan that did not reach the model waits for the user's next message. (Superseded, the amendment removed: see "A restart continues a cut-off build". The rewording above still holds, except that a restart now continues a build it cut off.)
- **Source:** Coordinator, review round 3
- **Fixed, `<leader>1` approved:** a key that does nothing in the review restarts the wait, even one already over. Key Sequences work only in the Composer, so the leader did nothing and the `1` approved. Cost: after such a key, Ctrl+Enter included, Enter needs a one-second pause. Source: Resolver, review round 3.
- **Tracked, older gaps:** Super, Hyper and Meta presses act as plain keys (`miso-50cz`), and a leader sequence can answer the shared prompt panel (`miso-tj8x`).
- **Tracked, review round 4:** a prompt from an editor, Ready behind a turn that was being sent when the Daemon restarted, gets a false error before its answer (`miso-8ru3`). It was already so behind a typed turn; it now also covers plan and `!` command turns. Accepted here because the hang this round fixed is far likelier.

## A restart continues a cut-off build

- **Decided:** a build that a restart cut off, before or after the model's first event, continues by itself when the Session is loaded, in the Mode it ran in, by the ordinary recovery (cut-off count and GivenUp included). A build the user stopped, or whose first call failed, still waits and goes only with the user's next message, also after a later restart.
- **Why:** Restart Continuation now does for every turn what had not been built when "a plan that didn't reach the model was sent without the person" made a cut-off build wait, and it continues in the recorded Mode, so a Saved Default of Plan no longer changes what the build is sent in.
- **Replaces:** the restart case in that entry and in review round 3, and our amendment to ADR-0015.
- **Also:** the reply to a later call now stands below what that call took, though a held plan turn waits above it.
- **Source:** the user, 2026-12-31, after rebasing on Restart Continuation

## Messages queued while drafting

- **Decided:** the plan is not presented while the user's messages are pending. A new turn takes them first, and only then can the plan be presented ("you should start a new turn with pending turns before presenting plan").
- **Why:** after "Approve and clear context" the planning Session answered such a message and the build never saw it (`miso-7ois`).
- **Unchanged:** a message that arrives after the review has opened.
- **When:** decided once, as the response that asked for approval ends. A `!` command, running or settled, is not a message.
- **Source:** the user, 2026-12-31

## Command Picker: a space after a Skill

- **Fixed:** a space after a Skill's name closes the picker and keeps the text, as after `/plan`, so its arguments are never lost (`miso-fr56`). This replaces "Skills and other commands are unchanged" in the T14 entry for Skills only.
- **Source:** the user asked for the fix, 2026-12-31

## A restart during the response that asks for approval

- **Decided:** a review whose response a restart cut off was never presented. If a message waits, recovery settles the call with the "a message comes next" result and the message goes first. Without one, the review opens. A review that was already presented stays open.
- **How they are told apart:** the logged turn is still Streaming only if the response never ended. Recovery moves it on, so it must decide there; nothing new is stored.
- **Source:** applying the user's rule in "Messages queued while drafting"
