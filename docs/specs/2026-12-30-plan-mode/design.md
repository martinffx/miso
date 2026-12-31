# Plan Mode: fullscreen review and targeted drafting

Supersedes the tool actions, review panel and default prompts of [Plan tool](../2026-12-27-plan-tool/design.md). Its file storage, approval rules and Session handoff stay, except where this document changes them.

## Problem

Users plan with Miso before building, and the mode gets in their way:

- **Reviewing.** The draft shows as raw, muted Markdown in a panel of at most 28 rows. Feedback is a third option that opens a separate editor.
- **Drafting.** The model has to juggle five actions, and any change resends the whole document. The transcript shows each draft as escaped JSON.
- **Flow.** The model can plan only when told to. The user can't edit the draft from the review, can't approve with a small remark, and gets no help finding what changed in a second review.

The plans themselves are good. Claude Code's plan mode is the reference for the experience.

## Scope

- **In scope:** entering Plan Mode, targeted draft edits, plan tool lines, a fullscreen review with change marks and an external editor, notes on approval, settings carried into a clean-context build, and the approved plan in the transcript.
- **Out of scope:** plan content and style, browsing or cleaning up old plans, reopening a review after approval, blocking shell commands that change files, and review in `miso acp` or `miso -p`.

## User Stories

All stories are musts.

### US-1 · Enter planning

As a user, I want Miso to plan when I ask or when I agree to it, so that planning never surprises me.

- Given Code Mode, when I ask for a plan, then the model enters Plan Mode for its next call without a prompt.
- Given Code Mode, when the model thinks a change needs a plan and I haven't asked, then it asks me with a yes/no question first. If I decline, it stays in Code Mode.
- Given an idle Session, when I type `/plan`, then the Mode becomes Plan. When I type `/plan <task>`, then the task is also submitted, in Plan Mode.
- Shift+Tab and `/mode` switch without a prompt, as today.

### US-2 · Draft without noise

As a user, I want drafting to look like any other tool call, so that I read the plan once, in the review.

- When the model writes the draft, then the transcript shows `WritePlan(<file name>)`. When it edits the draft, then it shows `UpdatePlan(<file name>)`. Neither line shows plan text. A failed call shows its error.
- When the model changes part of the draft, then it sends only the old and new text.
- Given an unapproved draft, when I leave and re-enter Plan Mode or resume the Session, then the same file stays active.
- Given an approved plan, when the model next writes a draft, then a new file is created and the approved one is unchanged.

### US-3 · Review the full plan

As a user, I want to read the whole plan and decide, so that I know what I'm approving.

- When the model requests approval, then the review covers the whole terminal and shows the rendered plan from the top. I can scroll to its last line, and the choices stay on screen.
- The choices are **Approve** (preselected), **Approve and clear context** and **Revise**.
- When I highlight Revise, then I can type in place. Enter sends the text, and the model continues in Plan Mode with the same draft. Empty text isn't sent.
- When I press Shift+Tab with text typed, then the plan is approved with the context kept, and the text goes to the model as a note after the plan. The file doesn't change. With no text typed, Shift+Tab does nothing.
- When I press Esc, then the review closes, the turn ends, the draft stays active and the Mode stays Plan.
- A key held down from before the review opened can't approve it.

### US-4 · Edit the plan myself

As a user, I want to open the plan in my editor, so that I can fix a line without describing it.

- When I press Ctrl+G in the review, then the file opens in `$VISUAL`, else `$EDITOR`, else `vi`.
- When the editor closes, then the screen returns and the review shows the file as it is now.
- When the editor can't start or exits with an error, then the review stays open and says why.
- When I then choose Revise, then the model is told to read the draft before changing it.

### US-5 · See what changed

As a user, I want changes marked in a later review, so that I don't reread the whole plan.

- Given I have seen an earlier version of this plan in this terminal, when the review shows a different version, then a coloured bar marks the lines that are new or changed. Removed text isn't shown.
- Given I haven't, then no line is marked.
- If the file changes between showing and approving, then nothing is built, the new text is shown with its changes marked, and I decide again.

### US-6 · Build from the approved plan

As a user, I want the build to start from exactly what I approved, under the permissions I already set.

- **Approve** continues in Code Mode with the conversation.
- **Approve and clear context** moves only my terminal to a new Code Session that receives the plan and no earlier conversation. If it can't start, I return to the review with the draft active.
- Approving changes neither Yolo Mode nor Auto Approval. A clean-context Session starts with both as they were in the planning Session, and nothing is saved to `miso.toml`.
- The transcript keeps the full rendered plan under "Plan approved", followed by my note if I gave one. A clean-context Session opens with it.

## Constraints

- Only a choice in the review approves a plan. Chat, remembered rules, Auto Approval and Yolo Mode can't.
- Planning stays with the root. Subagents can't call `plan` (`ToolScope::RootOnly`, `crates/agent/tools/src/plan.rs`).
- The UI never imports providers and the Agent owns the Session (ADR-0008). Views draw from selectors and keep local state (ADR-0014).
- v0.1.0 is published with the current plan tool. Its Session Logs must stay readable.
- Drafts keep the 1 MiB limit, the private directory and the refusal of symlinks and hard links.

## Context

| Concern | Existing solution | Decision | Current requirement |
|---|---|---|---|
| Plan actions | `PlanAction`, `crates/agent/tools/src/plan.rs` | modify | US-2 needs targeted edits and one way to write |
| Ordering | `next_plan` holds later plan calls until earlier ones settle, `tool_call_assembly.rs` | reuse | US-3: a review never shows text from before an edit in the same response |
| Draft storage | `PlanFile`, `crates/agent/session/src/plan_file.rs` | modify | US-2 adds an edit; containment and limits stay |
| Match rules | Exact, unique match unless `replace_all`, `crates/agent/tools/src/tool/edit.rs` | reuse the rules | US-2; the workspace resolver there doesn't fit a file outside the workspace |
| Consent to plan | Root-only `question` tool, available in every Mode, `tools/question.rs` | reuse | US-1 |
| Review state | `QuestionLifecycle::PlanReview`, `review_id`, reread before build, `plan/review.rs` | reuse | US-3 and US-5 |
| Decisions | `PlanDecision`, `crates/core/src/types/plan_review.rs` | modify | US-3, US-4 and US-6 add a note and a refresh |
| Review View | `PlanReviewView` over `PromptPanel`, whose body lines are plain text in one tone | modify | US-3 needs rendered Markdown and its own layout |
| Frame layout | `prompt_band` caps a prompt at 28 rows and always leaves the Transcript one, `layout.rs` | modify | US-3 needs the whole frame |
| Markdown | `draw_on`, private to `miso-ui-components` | modify | US-3 needs rendered rows outside the Transcript |
| Transcript cards | A plan call falls through to the generic card, which prints its JSON input, `projection/item.rs` | modify | US-2 and US-6 |
| External editor | None. `RealmTerminal` can give the terminal back but not retake it | new | US-4 |
| Handoff | `plan_handoff.rs` sends the instruction as text to a new Session | modify | US-6 adds the plan's parts and two settings |
| `/plan` | None. The slash parser already splits a name from its arguments | new | US-1 |

Two facts shape the design. `write` and `edit` never prompt in Miso, so approval has no "approve edits" variant. Yolo Mode and Auto Approval are switches beside the Mode, so approval has no reason to touch them.

## Architecture

The `plan` tool stays one root-only tool that the Agent loop handles in order. The Agent owns files, reviews and decisions. The View renders the published review and sends decisions. The Daemon moves the approving Client.

| Module | What it gains | Tested through |
|---|---|---|
| `miso-core` | `ApprovedPlan`, new `PlanDecision` variants, optional plan data on a user message, `/plan`, prompt text | Event replay, serde round trips, command recognition |
| `miso-session` | `PlanFile::edit` | Temporary directories: missing, ambiguous and repeated matches, size limit, links |
| `miso-tools` | New action fields and schema | Accepted and rejected arguments |
| `miso-agent` | `write`, `edit` and Refresh handling; the note; starting a build with carried settings | Fake-provider turns, published Sessions |
| `miso-daemon` | A typed handoff | Two connected Clients, failed starts |
| `miso-ui-components` | Plan tool lines, the "Plan approved" block, a public function for rendered Markdown rows | Rendered rows |
| `miso-ui-views` | A rewritten `PlanReviewView` | Key presses and rendered frames |
| `miso-ui` | A full-frame prompt, and running the external editor | Layout tests, a fake editor and terminal |

`agent_loop.rs` (872 lines) and `types/event.rs` (877) are near the 1000-line limit and gain nothing. New Agent code goes in `agent_loop/plan.rs` and its submodules.

### Consent

The Code prompt tells the model to call `enter` when the user asked for a plan. When the model thinks one is needed, it asks first with `question`, and calls `enter` only on yes. Miso can't tell whose idea it was, so this is guidance.

### Messages sent while drafting

No review opens while a message the user sent has not gone to the model: queued, or still loading its File References. This is decided when the response that asked ends, which is when the review would be presented. `request_approval` then completes with a short result saying a message comes next, and the open turn is interrupted as for steering, so the next call carries the message, in Plan Mode with the same draft. While a message still loads, the next call waits for it; if it is rejected, the model goes on without it and can ask again. A `!` command, running or settled, doesn't hold the review back. A response that fails or is cut off presents no review, as before. A restart can cut off a response after its request is logged: that review was never presented, so if a message waits, recovery settles the call the same way and the message goes first. A review presented before a restart stays open, over later messages too. A message that arrives after the review has opened stays queued until the decision. This rule covers only a review that would otherwise open, so `miso -p` and `miso acp` are unchanged.

### `/plan`

`/plan` alone switches the Mode. With a task, it switches the Mode and then submits the task to main. The Command Picker closes, keeping the text, as soon as a space follows `/plan`. The task is then ordinary Composer text: `@`, paste and Shift+Enter work, and one Enter sends it. Deleting the space doesn't reopen the picker. Other commands keep today's behaviour. A task that is itself a built-in command is refused, so `/plan /clear` can't drop the Session.

### Review View

`PlanReviewView` stops using `PromptPanel`, which stays unchanged for the other prompts. It holds the scroll position, highlighted choice, typed text and last seen plan. From top to bottom it draws:

1. The rendered plan, with a one-column gutter for change marks.
2. A dashed and a solid rule.
3. `Would you like to proceed?` and the three choices. Typed text replaces the Revise label and wraps. Beyond its first row it takes at most a third of the frame, then scrolls with the cursor. While text is typed, both Approve rows also end in `· with this feedback`, which wraps and is never cut.
4. `shift+tab to approve with this feedback`.
5. The lines hidden above and below, such as `↑ 9 · ↓ 13 more lines`.
6. `ctrl+g to edit in <editor> · <path> · esc to cancel`. In a narrow terminal the path shortens to the file name, then moves to its own row.

The typed text has the 32,000-character input limit. A keystroke or paste that would pass it is refused whole and the review shows the limit message, so text is never cut. The text belongs to one approval request. It stays, with the highlight, through a Refresh, a file that changed on disk and a failed decision, until that request is settled in this terminal or another. The next request starts at the top of the plan, with no text and Approve highlighted.

Enter on either Approve choice sends the typed text as the approval's note, in the context that choice names. Blank text sends no note. On an Approve choice with no text typed, `1` and `2` act as Enter on that choice and `3` highlights Revise. Every other key that edits text, by the text editor's own keymap, and every paste go into the text and highlight Revise, whichever choice was highlighted. While Revise is highlighted, every digit is text. ↑/↓ move the highlight, on Revise through the rows of the text first, so ↑ leaves only from its first row. Home/End scroll the plan unless Revise is highlighted. Shift+Tab always keeps the context, whichever choice is highlighted.

The layout gives a Plan Review the whole frame, with every other band at zero rows. The Transcript keeps its scroll position. An open picker closes, as it does for every other prompt, and the Composer's draft returns after the review. In a terminal too short for everything, the choices win and the plan keeps at least one row. Where no choice fits, in a frame of one row or a few columns, the plan shows and the keys that decide do nothing until the terminal grows. The existing one-second held-key delay (`HELD_KEY_DWELL`) covers Enter, `1`, `2` and Shift+Tab, on Revise too. Until the second has passed, every key or paste except those that scroll starts it again, so the end of a message typed as the review opens lands in the text and its Enter sends nothing. After that, typing doesn't start it again; leaving typed text with ↑ does, and so does a key that does nothing in the review, such as the leader, so `<leader>1` pressed out of habit can't approve.

Characters in the plan that draw nothing or move what follows, such as control, zero-width and direction characters, show as escapes such as `\u{200B}`, so no text the model receives goes unseen. Three ordinary cases don't: a tab draws as spaces to the next 4-column stop, CRLF as a line end, and an emoji or keycap without its single U+FE0F. Backslashes aren't doubled, so a typed `\u{200B}` looks like a real one; either way the code is on screen.

Bold typed with `**` is drawn without its marks. Every other emphasis mark (`*`, `_`, `__`, `~`, `~~`) stays as typed, because names, globs and paths hold them too; a single `~` adds no style. The `**` marks stay as well where they may be part of the text: with an ASCII letter or digit against them from outside, around text that ends in `/` or starts with a quote, a comma or closing punctuation, or where both marks stand before a slash, as in `**/*.ts,**/*.tsx`.

A block that holds anything rendering would leave out, such as a comment or a link title, shows as its source. A code block fenced with one known language word stays highlighted, with that word as typed on a muted row above the code.

Ctrl+↑/↓ scroll and Ctrl+G edits. While the review is shown, Ctrl+G belongs to it, even if the user's keymap binds it.

### Change marks

The View keeps the path and text of the last plan it drew, and keeps them after the review closes. When a review for the same path has different text, it renders both and compares the lines. New or changed lines get the bar. Nothing is stored in the Session, so a terminal attached later shows no marks.

### External editor

A small module in `miso-ui` owns the handover, behind a trait with a fake for tests:

1. Stop the input thread reading the terminal and wait until it has stopped, so the editor gets every key.
2. Give the terminal modes back, as `restore` does.
3. Start the editor through the shell with the plan's path as an argument, so `EDITOR="code --wait"` works.
4. While it runs, keep handling Agent and Daemon updates but draw nothing.
5. Retake the terminal modes, resume input and redraw everything. If the editor succeeded, send Refresh.

The terminal is given back and retaken also if the editor fails. No Refresh is sent then, and the review says why. A panic or a signal while the editor runs must not give the terminal back twice. The module takes no path from the model: it uses the one in the published review.

Refresh rereads the file and always publishes a new `review_id`, even if the text is the same. That reuses the existing flow for a replaced review.

### Several terminals

The first decision wins, as today. If another terminal approves while an editor is open, the build uses the text that was approved. A later save changes only the file. The returning terminal finds no review and shows the Session.

## Tool API

| Mode | Action | Fields | Result |
|---|---|---|---|
| Code | `enter` | none | Plan Mode from the next call |
| Plan | `write` | `topic`, `markdown` | Creates the draft, or replaces the active one, and returns its path |
| Plan | `edit` | `old_string`, `new_string`, optional `replace_all` | Replaces the matched text and returns the path |
| Plan | `read` | none | The path and current text |
| Plan | `request_approval` | none | Waits for a decision |

- `write` replaces today's `start` and `update`. `topic` names a new file and is ignored for an active one. If the active file is missing, `write` creates a new one.
- `edit` fails without changing the file if there is no active draft, no match, more than one match without `replace_all`, or a result over 1 MiB.
- Errors keep the current codes and tell the model what to do next.

The Plan prompt describes writing once, editing in place and requesting approval. It otherwise keeps its current guidance.

## Session data and protocol

```rust
struct ApprovedPlan { path: String, markdown: String, note: Option<ApprovalNote> }

enum PlanDecision {
    Approve { context: BuildContext, note: Option<ApprovalNote> }, // Keep | Clear
    Revise(ApprovalNote),
    Refresh,
    Dismiss,
}
```

- **User text:** the note and the Revise text are the existing `ApprovalNote`: trimmed, not blank and at most 32,000 characters. The View parses it before sending, and decoding a request parses it again. A request with blank or longer text is refused as invalid params and changes nothing. A stored `ApprovedPlan` whose note doesn't parse loads without the note.
- **Build here:** the settled tool result carries the instruction as text for the model and `ApprovedPlan` as its display data, as `FileDiff` does for edits.
- **Clean context:** the first user message has the instruction as its text and an optional `ApprovedPlan` for display. The field defaults to none.
- **Instruction text:** the current sentence, the approved Markdown, then the note under its own heading if there is one.
- **Handoff:** the Agent sends the Daemon the `ApprovedPlan` with the Yolo and Auto Approval values. The new Session applies them before its first call. If Auto Approval can't run there, it stays off and Miso says why.
- **Unsent plan:** a plan that didn't reach the model, because the user stopped the build or its first call failed, waits for the user's next message, which sends it in the Session's Mode at that moment. A `!` command or a Subagent result does not send it on its own, also after a later restart: it goes with the user's next message, including one already queued behind the build.
- **Cut-off build:** a build that a restart cut off, before or after the model's first event, is not unsent. It continues by itself in the Mode it ran in, by the ordinary recovery of [Restart Continuation](../2026-12-30-restart-continuation/design.md), cut-off count included.

**Compatibility.** Session Logs from v0.1.0 load unchanged. Stored calls to `start` and `update` are history text; their transcript lines read `WritePlan` and `UpdatePlan`. `PlanReview` keeps its stored form. The new `PlanDecision` breaks the Client protocol, so the release must raise `MIN_SUPPORTED`, and its comment in `protocol.rs` must list these types.

## Documentation

- **ADR-0026:** amend for the new actions, the fullscreen review, notes and Refresh.
- **ADR-0017:** amend decision 4. An approved clean-context build starts with the planning Session's Yolo setting. The user turned it on, and only the user's approval carries it over.
- **`crates/agent/CONTEXT.md`:** update Plan Review for its decisions and Active Plan for when a new file starts.
- **`crates/ui/CONTEXT.md`:** rewrite Plan Review View.
- **`docs/usage.md`:** rewrite "Review a plan", and add `/plan` and the editor.

## Trade-offs

- **Ordinary `write` and `edit` on the plan file**, as in Claude Code. Rejected: it needs exceptions to the workspace and protected-path rules, a block for Subagents, the link checks repeated, and approval made to wait for earlier edits.
- **Separate plan tools.** Rejected: four definitions in every request and a second tool name to accept in stored Sessions, for the same result on screen.
- **A dedicated consent prompt for entering.** Rejected: `question` already does this, and neither version can verify whose idea planning was.
- **Change marks stored in the Session.** Rejected: they describe what one terminal has seen.

Known limits:

- `write` replaces the whole active draft, including outside edits and an unapproved plan for another task. The model is told to read first after a review.
- Esc and Ctrl+C close the review at once and drop typed text.
- A `**` pair that is part of the text but matches none of the cases under Review View, as in `/**x**/`, is drawn as bold without its marks.
- An editor started through an interactive zsh (`zsh -ic '...'`) keeps the terminal, which stops or ends Miso. Put `; true` inside the command zsh runs, as in `zsh -ic 'nvim "$@"; true' zsh`, or use a script.
- An editor that returns at once needs its wait flag, or the review refreshes before the user has edited.
- A shell command the user allows can still change files in Plan Mode (ADR-0026).
- A crash during a clean-context handoff can still leave both Sessions, as today.

## Verification

Each acceptance criterion is tested at the level named in the architecture table. The external editor also needs a manual check in a real terminal, with `nvim` and `code --wait`: keys reach the editor, the screen returns intact, and quitting Miso afterwards leaves the shell usable.

## Open Questions

None.
