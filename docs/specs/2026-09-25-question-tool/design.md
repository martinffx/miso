# Question Tool

## Problem

Miso needs a structured way for the assistant to ask the user questions and
receive answers within an Assistant Turn. Ordinary conversation does not provide
selectable answers, attached notes, or a focused multi-question interaction.

The user should be able to choose a suggested answer or select “None of the
above,” and optionally attach a note that explains the choice or supplies an
alternative answer before the assistant continues.

## Scope

**In scope:** a blocking `question` tool available in every Mode; several
questions per call; single-choice answers with optional notes; an always-present
“None of the above” choice; Tab to attach notes; Codex-style question navigation;
Vim and Emacs navigation aliases; durable submitted answers and normal Assistant
Continuation.

**Out of scope:** implementation in this design phase, multi-select answers,
asynchronous background questions, automatic answers or timeouts, restoring
unfinished questionnaires after restart, free-text-only questions, a separate
custom-answer entry, and modal Vim editing.

## User Stories

### US-1: Answer questions — must

As a Miso user, I want to answer several related questions in a focused
interaction so the assistant can continue with my decisions.

- Given a question call in any Mode, the UI presents one question at a time.
- Every question supplies at least one suggested option. The user can choose an
  option or use “None of the above” and its optional note to supply an alternative.
- Enter records the current answer and advances; Enter on the last question
  submits the batch.
- An initially highlighted choice is not a recorded answer.

### US-2: Explain a choice — must

As a user, I want to attach a note to a selected answer without replacing it.

- Tab opens a note editor for the highlighted choice.
- Enter records the choice and note together.
- Leaving the editor preserves its draft.
- Notes remain attached to their option when switching choices.

### US-3: Reject suggested answers — must

As a user, I want “None of the above” to always be available.

- Miso adds this choice independently of model-supplied options.
- It is valid without explanation; Tab adds an optional note.
- Its note also serves as the custom-answer path; there is no separate entry.

### US-4: Review and navigate — must

As a user, I want to revisit questions without losing answers or drafts.

- Navigation is unrestricted and retains selections and notes, including drafts
  on questions that have not been answered.
- Changing a recorded choice or note makes that question unconfirmed until Enter
  records it again. Merely revisiting it does not change its confirmed state.
- Submission with unanswered questions requires confirmation.
- Confirmed omissions are explicitly recorded as skipped answers.
- Vim and Emacs navigation aliases work outside text editors; editors retain
  ordinary text entry and Emacs editing controls.

### US-5: Continue or dismiss — must

As a user, I want submitted answers to reach the assistant, and dismissal to
close the questionnaire without submitting drafts or stopping unrelated work.

- Answers and notes become the matching Tool Item's result and resume the same
  Assistant Turn without creating a User Turn.
- Escape and Ctrl-C have identical behavior: inside the editor they return to
  choices and preserve the draft; at the choices they dismiss the questionnaire.
- Dismissal discards the entire questionnaire's drafts, including answers already
  recorded with Enter, and returns a declined result without partial answers.
- Dismissal completes only this question call. Other tools continue, and the
  assistant can continue after all calls settle.
- Restart recovery marks an unfinished call interrupted and does not reopen it.
- Completed history displays each question, its answer, and any note.

## Constraints

- Keep the existing `Tool` interface and common execution gate.
- Inject the question service into the tool rather than extending `ToolContext`.
- The Agent owns Session state, request correlation, and persistence; the UI owns
  only transient interaction drafts and focus.
- Use existing Tokio channels and the existing text-area dependency.
- Waiting question calls consume ordinary execution slots. Other tools may use
  remaining slots; Assistant Continuation waits for all calls to settle.
- Questions are not approval barriers. Instruct the model to await answers before
  requesting actions that depend on them; do not pause other tool starts.
- Preserve existing steering and continuation rules.
- No new Session storage format or migration is required.

## Context and Research

Miso already has a shared Tool Registry, an execution gate, structured
`ToolOutput`, durable Tool Items, and recovery that interrupts unfinished work.
The existing `ToolResponse` command directly settles pending Tool Items; it
rejects running tools and is not sufficient to answer a registered question tool
that is awaiting user input during execution.

The UI has component-based focus and event handling, a Composer backed by a text
area, and an approval surface. Its normal event loop must continue handling
provider events, tool completion, resizing, and cancellation while questions are
visible.

| Concern | Existing solution | Decision | Current requirement |
|---------|-------------------|----------|---------------------|
| Registration and eligibility | `src/tool/catalog.rs` and `ToolEligibility::AllModes` | reuse | Advertise and execute `question` in every Mode |
| Execution and results | `src/tool/context.rs`, `src/tool/protocol.rs`, and the scheduler | reuse | Await execution permission and return an ordinary tool result |
| Answer routing | `src/agent/protocol.rs` and `src/agent/loop_task.rs` | modify | Deliver typed answers to a waiting invocation rather than directly settling a running Tool Item |
| Question request/reply service | No existing question service | new | Bridge the running tool and user interaction with cancellation and call correlation |
| Question interaction | No existing question component | new | Present multiple questions, choices, alternative answers through “None of the above,” and Tab notes |
| UI focus and layout | `src/ui/realm/model.rs` and existing components | modify | Replace the Composer area temporarily while preserving its draft and visible history |
| Plain-text editing | Existing text-area dependency and Composer editing conventions | reuse | Edit notes with familiar keys and paste support |
| Session history | Existing Tool Item input and common result envelope | reuse | Persist requests and submitted answers without a new format |
| Recovery | `Session::recover_open_tool_response_turns` | reuse | Interrupt unfinished questionnaires without reopening or resubmitting them |

### Reference Implementations

The following local checkouts were inspected. Tests were read, not executed.

| Project | Revision | Relevant source | Lesson |
|---------|----------|-----------------|--------|
| Codex | `d7b07d45517a793acfba4cbf8de697d723cceb46` | `codex-rs/tui/src/bottom_pane/request_user_input/mod.rs`, `codex-rs/core/src/tools/handlers/request_user_input.rs`, and protocol types | Use its blocking, one-question-at-a-time flow, explicit answer recording, and Tab notes; preserve notes when leaving the editor instead of copying its clearing behavior |
| OpenCode | `5d90f633af29c4690eee91bbd2b1541f8d03367e` | `packages/opencode/src/question/index.ts` and `packages/opencode/src/cli/cmd/run/question.shared.ts` | Separate draft transitions from rendering and reply effects; keep pending request cleanup explicit |
| Zerostack | `16fadb3b8f29238a5716eaf937ecf9d41a42f946` | `src/extras/advisor/mod.rs` and `src/ui/mod.rs` | A small request channel plus one-shot reply can suspend an ordinary tool; avoid its nested input loop and empty-answer cancellation sentinel |

Codex is the chosen interaction reference. OpenCode's final review tab is not
adopted: Enter on the last question submits, with confirmation only when answers
are missing. Zerostack has no dedicated multi-question choice tool; its human
handoff is a runtime reference only.

Miso intentionally differs from Codex's interruption behavior: Escape and Ctrl-C
both return from note editing without clearing the draft, then dismiss only the
questionnaire when pressed at the choices. Codex's inspected interruption path
discards partial answers and interrupts the turn. Miso also discards all partial
answers on dismissal, but returns a normal declined result instead. One synthetic
“None of the above” choice with an optional note covers alternative answers.

## Architecture

### Question Tool

The registered `QuestionTool` implements the existing `Tool` interface and uses
`AllModes` eligibility. It validates arguments locally, awaits the existing
execution gate, then sends a typed request through its injected question client
and awaits a reply. It returns structured answers through `ToolOutput`.

There is no additional execution phase, permission approval, or shared
`ToolContext` question method.

### Agent-Owned Question Service

Use Tokio request and one-shot reply channels. The Agent owns pending requests
and correlates replies by Session ID and Tool Item ID. Register the waiter before
publishing the UI request. Validate replies against the original request.

Concurrent calls queue in arrival order, with one questionnaire visible at a
time. Requests and replies are processed while provider streaming or other tool
work remains active. Sending and waiting are cancellable, and closed channels
fail promptly. Stale, duplicate, malformed, and mismatched replies cannot settle
another invocation.

Completion follows the normal scheduler and Agent persistence path. Cancellation,
session switching, shutdown, and tool settlement remove pending interaction
state. Cleanup must not depend on the UI submitting an answer.

User dismissal resolves the current request with a declined result through normal
tool completion. It does not cancel the turn or other pending question calls.
The next queued questionnaire may then be presented. Runtime cancellation and
user dismissal remain distinct outcomes.

### Question UI

A dedicated component owns draft selections, notes, editor focus, and navigation.
Separate its state transitions from rendering and reply effects. Use the
existing text-area dependency for plain-text editing without slash commands or
File Reference processing.

The panel replaces the Composer area while questions are active. Session history
remains visible, and the ordinary Composer draft is preserved. Incoming
questionnaires immediately take focus, even when the Composer contains an unsent
draft. Pending questions take focus ahead of approval review; existing approval
decisions remain intact.
The event loop continues processing resizing, cancellation, provider events, and
tool results.

Lock submission while awaiting completion and clear the questionnaire only when
durable completion is acknowledged. Retain drafts on validation errors or
persistence failure while the UI remains active. Do not claim successful
submission or continue provider work when persistence fails.

### Interaction and Keybindings

The first choice is highlighted but not answered. Enter records a choice and
advances, or submits on the final question. Navigating away without recording an
answer leaves that question unanswered. Confirm before submitting a batch with
unanswered questions.

Changing a previously recorded choice or editing its note makes that question
unconfirmed. Navigating away preserves the edited draft but does not send the
old answer or silently confirm the new one. Enter confirms it again. If it is
still unconfirmed at batch submission, the unanswered-question confirmation
applies and an accepted omission becomes `skipped`, without draft content.
Merely revisiting a question does not invalidate its recorded answer.

Miso appends “None of the above” to supplied options. It can be recorded without
text; Tab adds an optional note that can explain rejection or supply an
alternative answer. There is no separate custom-answer entry. Each question
must have at least one model-supplied option.

Tab opens or leaves the note editor without discarding its draft. Enter inside
that editor records both the option and its note. Switching options retains each
option's own note rather than transferring it to another choice.

| Action outside editors | Standard | Vim | Emacs |
|------------------------|----------|-----|-------|
| Previous/next choice | Up/Down | `k` / `j` | Ctrl-P / Ctrl-N |
| Previous/next question | Left/Right | `h` / `l` | Ctrl-B / Ctrl-F |

Inside editors, letters type normally. Reuse Miso's existing Emacs editing
bindings: Ctrl-A/E, Ctrl-B/F, Ctrl-P/N, Ctrl-W, Ctrl-K/U, and Alt-B/F/D. Retain
paste support and modified-Enter newline behavior. PageUp/PageDown navigate
questions from either focus.

Escape and Ctrl-C perform the same action. Inside the note editor, either returns
to choices while retaining the draft. Outside editing, either dismisses the
current questionnaire, including from the unanswered-question confirmation.
Dismissal discards all drafts in that questionnaire and returns a declined result
with no partial answers. It does not cancel the Assistant Turn or other tools.

## API Design

The model-facing tool is named `question`:

```json
{
  "questions": [
    {
      "id": "language",
      "header": "Language",
      "question": "Which language should we use?",
      "options": [
        {
          "label": "Rust",
          "description": "Matches the existing project."
        }
      ]
    }
  ]
}
```

Require a nonempty question list, unique nonblank question IDs, nonblank question
text, and at least one option per question with a nonblank label. Reject empty
options lists. Apply the existing aggregate tool-argument byte limit and fixed
questionnaire limits: 10 questions, 10 suggested options per question, 2,000
characters for question text, 120 for option labels, 500 for option descriptions,
and 64 for IDs and headers. Count Unicode scalar values, not UTF-8 bytes. Advertise
these bounds in the tool schema and enforce them before presenting a request.
Keep structural validation separate so older saved history remains readable.
Do not introduce separate configurable limits. The tool description instructs the model not to
supply the UI-owned “None of the above” entry and to await answers before
requesting actions that depend on them.

Add typed question request/response data and Agent commands/events for presenting
requests, submitting answers, and dismissing the questionnaire. Keep these replies
separate from ordinary Composer submissions. Correlate the boundary with Session
ID and Tool Item ID.

An answered batch has `outcome: "answered"` and maps question IDs to tagged answers:

- `option`: `option_index`, canonical `label`, and optional `note`.
- `none`: optional `note`.
- `skipped`: no answer content.

```json
{
  "outcome": "answered",
  "answers": {
    "language": {
      "kind": "option",
      "option_index": 0,
      "label": "Rust",
      "note": "Keep the existing dependencies."
    }
  }
}
```

Resolve option labels from the original request, rather than trusting a
client-supplied label. Validate IDs and option indices against that request.
Trim submitted text and omit empty notes. Include every question ID, using
`skipped` for confirmed omissions in an answered batch. Alternative text is the
optional `note` on a `none` answer; there is no `custom` variant.

A dismissed batch returns only:

```json
{"outcome":"declined"}
```

It has no `answers` field and includes none of the discarded drafts. Dismissal
is normal tool completion, not execution failure, permission denial, or turn
cancellation. Keep runtime cancellation distinct from both batch outcomes and
every answer kind, including `none` and `skipped`.

Store the structured batch result in `ToolOutput.data` without repeating its
content in `ToolOutput.text`. Use the common error and cancellation envelope for
failed or interrupted calls. An unavailable or disconnected UI must fail or
cancel the request rather than leave it waiting indefinitely.

## Data Model

Existing Tool Item input stores the question request; its common terminal result
stores either the submitted answers and notes or the declined batch outcome.
Discarded drafts are never included in a declined result. Question IDs are scoped
to one call. Session and Tool Item IDs identify the interaction at the Agent/UI
boundary.

Pending reply channels, question queues, highlighted choices, editor state, and
unsubmitted drafts are runtime state. They are not persisted. Successful results
replay from Session history without executing the tool or requiring its registry
entry. Recovery interrupts unfinished calls without reopening questionnaires.

No migration or new Session state is required. Record submitted answers on the
Tool Item; they are Tool Answers, not new User Turns or steering submissions.

## Trade-offs

- An injected service preserves the shared Tool interface and matches the
  centralized-tool design. Extending `ToolContext` was considered but would
  expand the shared protocol for a capability currently needed by one tool.
- Question calls occupy ordinary execution slots while waiting. This preserves
  the current scheduler; other tools can use remaining capacity. The model must
  sequence dependent actions after answers rather than rely on a global barrier.
- Codex-style last-question submission keeps the interaction short. Missing
  answers still require an explicit confirmation.
- Structured answer tags and a separate note field preserve meaning better
  than positional strings or a `user_note:` string convention.
- Preserving editor drafts intentionally differs from Codex's current clearing
  behavior when leaving notes.
- Escape and Ctrl-C both go back from editing, then dismiss only the
  questionnaire. This keeps key behavior consistent and avoids stopping
  unrelated tools. Actual runtime interruption remains a separate lifecycle path.
- Dismissal is atomic for the batch: it discards even locally recorded answers.
  Only final submission sends answers to the assistant.
- “None of the above” and its optional note cover both rejection and alternative
  answers, avoiding a redundant custom-answer entry. Requiring suggested options
  keeps one interaction flow for all questions.
- Editing a recorded answer requires reconfirmation. Unrestricted navigation is
  retained, so an unconfirmed revision may be explicitly skipped at submission.
- Immediate question focus can interrupt Composer typing; the draft is preserved.
- Drafts are lost on restart. Supporting recovery of interactive requests and
  drafts is outside the current requirement.
- There is no timeout or automatic selection. Highlighting a default is never
  consent to submit it.
- Navigation aliases provide familiar Vim and Emacs controls without adding a
  modal editor or a new editing-mode configuration.

## Validation

Implementation must cover:

- Registry advertisement and execution in every Mode.
- Multiple questions, rejection of empty options, the mandatory “None of the
  above” choice, alternative answers through its note, option notes, and confirmed
  skipped answers.
- Standard, Vim, and Emacs navigation; editor keybindings and paste; draft
  retention; distinction between highlighting and recording an answer.
- Identical Escape/Ctrl-C behavior in the editor, choices, and unanswered-question
  confirmation; whole-batch dismissal without partial answers or cancelled peers.
- Editing a recorded choice or note requires reconfirmation; revisiting alone
  preserves confirmation; skipped revisions do not leak old answers or drafts.
- Immediate focus transfer with a nonempty Composer and preservation of its draft.
- Request/reply correlation, duplicate submissions, invalid responses, and
  unavailable or disconnected UI.
- Cancellation while delivering a request or submitting answers; session
  switching and shutdown; removal of obsolete UI requests.
- Several concurrent question calls, exhausted execution capacity, concurrent
  tools, and coexistence with approval review.
- Persistence failure without false success or provider continuation.
- Durable result replay and interruption of unfinished calls on recovery.
- Terminal resizing, narrow layouts, scrolling, Unicode, and terminal-text
  sanitization.
- End-to-end Assistant Continuation receiving answers and notes without adding
  a User Turn.
- Answered and declined result contracts, including Assistant Continuation after
  dismissal and absence of discarded drafts in durable history or provider input.

After implementation, run repository Rust tests, formatting checks, and strict
Clippy checks. For this design-only artifact, check placeholders, internal
consistency, scope, ambiguity, and necessity; implementation tests are not needed.

## Open Questions

None. The interaction, architecture, contracts, keyboard aliases, trade-offs,
and validation requirements were approved during the design workshop and refined
through the subsequent grill session.


## Approved review follow-up: shared input limits and rendering

Main prompts and question notes use the same 32,000-character limit. Count Unicode
scalar values after existing sanitization, including whitespace and newlines,
before trimming. Enforce the limit in the shared Composer and at prompt/note
submission boundaries. Reject overflowing typing, paste, newline, or file-reference
insertion atomically, preserving the previous text, cursor, and selection. Show
“Input exceeds the 32,000-character limit.” Never truncate a paste. Oversized
restored drafts remain visible and can be shortened, but cannot be submitted or
grown. The cap applies per submission, not to accumulated turns or referenced
file contents.

On agent disconnection, preserve question drafts and show the error. Escape and
Ctrl-C still leave note editing first; subsequent dismissal clears the panel
locally and restores normal input/quit behavior without claiming submission.

Cache active-question wrapping until content, selection, error, width, or theme
changes, and pass only visible rows to the renderer. Reuse session rendering until
a snapshot, shell output, width, theme, or relevant reasoning animation changes;
height-only layout changes reuse the lines. Preserve complete durable history.
