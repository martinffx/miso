# Shared Prompt UI

One `PromptPanel` widget for permission prompts and question prompts, built on session-owned prompts. It fixes the two High safety problems found in review of `feat/shared-prompt-ui` and replaces the copied approval and question panels.

Supersedes the 2026-10-10 version of this document, which targeted `ExecuteApprovedTools` and submit-only decisions. That branch removed both (see `docs/specs/2026-10-11-session-owned-prompts`). The old `plan.json` in this folder is stale and must not be executed.

## Problem

- **Safety (High).** The approval panel selects a call by index (`components/approval.rs:34,324`). A sent decision hides its call at once (`prompts.rs:136`), so a repeated `a` approves the next call before it has been drawn, possibly one from another Session. The panel also takes focus from the composer while the user types (`model.rs:1452`), and `A`/`D`/`R` match with modifiers, so Ctrl-A (line start in the composer) approves. With no confirm step, one keystroke starts a command.
- **Duplication.** The approval panel, the question panel and the permissions panel each have their own wrap-aware list, follow-selection and footer (`components/question.rs:67-214`, `approval.rs:268-282`, `permissions.rs`), and they drift apart.
- **Review findings.** These are unfixed on the branch:
  - A second Esc after denying a child's calls cancels the root turn.
  - The in-flight overlay is cleared by any `Error`, and the owner order is lost while calls are hidden.
  - Every snapshot snaps the scroll.
  - "Remember" is two racing commands, so a child's call is recorded `Auto` and its note is lost.
  - `approved: bool` is paired with `Approver`.
  - `asked_question()` encodes UI ordering and authorises replies.
  - A parallel `proposals` vector is kept alongside the calls.
  - Denying an already-approved call is silently ignored.

Who has the problem: anyone approving tool calls or answering the model's questions in the terminal UI.

## Scope

**In scope**
- A shared `PromptPanel<K>` widget with `PermissionPrompt` and `QuestionPrompt` adapters. Permission and question prompts stay separate prompts.
- Selecting by `ItemId` and arming on render; modifier-free commits; focus that never leaves the composer while it has a draft or a picker is open.
- One owner-scoped "always allow" decision; `Decision` replaces `approved: bool`; a correlated `DecisionRejected` event.
- `PromptQueue`, which replaces `PromptOrder`, `ApprovalQueue`'s showing state and `QuestionState`.
- Notes on approve and deny in the UI.
- Removing question skipping.
- Accepting a reply to any asked question.
- The cleanup items in miso-u1pb.

**Out of scope**
- A Review tab.
- A merged strip of permission and question tabs.
- A "N more commands already allowed" line.
- Moving the unsandboxed warning to a startup banner (miso-1n2.5).
- Moving `/model`, `/mode`, `/theme`, `/agents`, `/help` or `/permissions` onto the panel.
- The `read_roots` policy and the shell `cd` guard.
- Guarding against held-key repeat.

## Terminology

- **Waiting Session**: the root Session or a Subagent Run whose open turn has calls or questions waiting on the user. In code it is `Owner::Root(id) | Owner::Child(id)`.
- **Permission prompt**: the tabs for one Waiting Session's calls that are `AwaitingApproval`.
- **Question prompt**: the tabs for the questions of one `Asked` `question` call. It exists only on the root.

## User Stories

- **US-1 (must) One look for every prompt.** Permission and question prompts use the same `PromptPanel`: a tab strip (○ open, ✓ answered, … sent, ! refused), numbered options with descriptions, a pinned footer, and wrap-aware scrolling that keeps the selected option visible.
  - Keys: ↑/↓ move, a digit selects an option without committing it, ←/→ switch tabs, `Tab` opens a note on the selected option, Enter commits, Esc leaves an open note and otherwise interrupts. `j`/`k` are not bound.
  - Only Enter commits, and only with no modifiers held. `A`/`D`/`R` are removed.
  - A printable key the panel does not bind returns focus to the composer, is typed there, and disarms the panel, so typing a reply and pressing Enter never commits an option.
- **US-2 (must) Permission prompt, one tab per waiting call.**
  - Options: `1 Run once`, `2 Run, and always allow <rules>`, `3 Deny`. Option 2 appears only when the call offers rules (`request.shell.offer`).
  - Enter sends that call's decision at once. The tab shows `Sent; waiting for the agent` until a snapshot drops it.
  - The selection is a call's `ItemId`, never an index. After a commit, or when the selected call vanishes because a rule approved it, the selection moves to the next undecided tab, and Enter is inert until that tab's required rows (the command as shown, the rules a remembered approval would store, or the question's first line) have been on screen, and for 300 ms after the selection last changed or the last early key, whether by a key or by a snapshot. A snapshot never moves the selection onto a different call.
  - The chip names the Waiting Session and shows "n of m" when several wait. The unsandboxed warning is a banner pinned under the tab strip. It stays on every tab of the first prompt that shows a shell command (ADR-0001), and is not shown again for the rest of the run once such a prompt has gone. A question prompt never uses it up. The 12-line command clip and `V` stay.
- **US-3 (must) Question prompt, one tab per question in a `question` call.**
  - Options are the model's options plus "None of the above". Enter records that tab's answer, and the reply is sent once every tab has one. An answered tab can be answered again until then; it marks the recorded answer with a check mark, apart from the highlight, which can move without changing what will be sent.
  - There is no Review tab and no "Skip unanswered?".
  - Esc declines the whole call. An invalid reply reopens the prompt with the error.
  - The chip reads "Question" and permission tabs are labelled "Shell command" or the tool's title by miso, so a model question cannot pass as a permission prompt.
- **US-4 (must) Prompts never steal typing.**
  - A prompt is drawn above the composer. When it appears, it takes focus only if the composer has the keyboard and its draft is empty, or the stream view has it. It never takes the keyboard from the Permissions page or the agent inspector, and not from a draft. Otherwise it stays unfocused, shows "Ctrl-O: answer this prompt • Ctrl-O then Esc: cancel", and leaves the draft untouched. Ctrl-O works from the composer, the Permissions page, the inspector and the prompt. A key the prompt does not bind is dropped, not typed, while the Permissions page or the inspector is showing.
  - Ctrl-O moves focus between the composer and the prompt. Emptying the composer does not move focus.
  - Esc and Ctrl-C act on the focused component. An interrupt from the composer never denies calls or cancels the turn through the prompt.
- **US-5 (must) "Always allow" is one decision.** Option 2 records the call as approved by the user, with its note, and adds the rules to the root Session, for the root and for Subagent Runs alike. Other waiting calls the new rules cover are approved by rule. Nothing the user approved is recorded as `Auto`.
- **US-6 (must) Notes reach the model.** `Tab` opens a note on any option of either prompt kind.
  - Deny: `denied by user: <note>`.
  - Approve: `User note: <note>` appended to the result.
  - Questions: as today.
- **US-7 (should) Esc per Waiting Session.** Esc on the root's prompt cancels the turn. Esc on a Subagent Run's prompt denies that run's waiting calls, once a frame has drawn the prompt; before that, Esc and Ctrl-C are the composer's own interrupt (they stop the root's turn) and decide nothing. A second Esc before the snapshot arrives does nothing; it never cancels the root turn.
- **US-8 (should) Decisions are confirmed or explained.**
  - A sent decision marks only its own tab as sent, until a snapshot reflects it or the agent rejects that `ItemId`.
  - A rejected decision reopens the tab if the call still waits, and tells the user why either way, e.g. "that call was already decided and can no longer be changed".
  - Rejections from one Waiting Session never reopen another Session's tabs.
  - A Session keeps its place in the queue while its tabs are sent.
- **US-9 (should) Any asked question is answerable.** The agent accepts a reply for any `Asked` question in the open turn, not only the one the UI shows first. Within one Waiting Session, the UI still shows the permission prompt first and then questions in call order.

## Constraints

- No C dependencies; Rust with tuirealm and ratatui, as today.
- ADR-0003: parse at the boundary, impossible states unrepresentable, tests at component boundaries, a soft limit of about 800 production lines per file.
- Text from the model (questions, options, commands, titles) is untrusted and sanitized before display.
- Only the root Session asks questions. Children accept only `ToolApproval` commands (`subagents.rs:158`).
- The persisted format stays `miso-session-v4`.

## Context

| Concern | Existing | Decision | Requirement |
|---|---|---|---|
| Approval selection | `ApprovalSurface.selected: usize`, clamped by index when a snapshot arrives (`components/approval.rs:34,324`). A sent decision hides its call at once (`prompts.rs:136`) | modify: select by `ItemId`, arm on render | US-2 |
| Decision keys | `Key::Char('a'\|'A')` etc. with no modifier check (`approval.rs:381-397`) | delete: Enter commits, with no modifiers held | US-1 |
| Placement and focus | Approval is drawn full-height (`model.rs:2966-2980`). The question panel replaces the composer (`model.rs:2994`). `restore_input_focus` always focuses the prompt (`model.rs:1452`) | modify: drawn above the composer, focused only when the draft is empty, Ctrl-O toggles | US-4 |
| List, wrap cache, follow-selection, footer | `QuestionPanel` (width-keyed wrap cache; a test pins the re-wrap count) (`components/question.rs:27,160`). Copies in `approval.rs:268-282` and `permissions.rs` | modify: extract into `PromptPanel` | US-1 |
| Question drafts and skipping | `Questionnaire` (`confirmed`, `confirm_omissions`, `Skipped`) (`ui/realm/question.rs`) | delete: `QuestionPrompt` holds answers and skipping is removed | US-3 |
| What is waiting | `prompts()` returns one prompt per owner, approvals first (`prompts.rs:76`). `asked_question()` returns the first question, and only once no approval is left (`types/mod.rs:641`) | modify: per Waiting Session, its `WaitingCalls` then one `WaitingQuestion` per asked call | US-2, US-3, US-9 |
| Reply authorisation | `answer_question` accepts only `asked_question()` (`loop_task.rs:1444`) | modify: any `Asked` question, looked up by `ItemId` | US-9 |
| In-flight overlay | `PromptOrder.in_flight: HashSet<ItemId>`, cleared by any root or child `Error` (`model.rs:1441,1768`). `seen` drops an owner while its calls are hidden (`prompts.rs:146`). In-flight state is split over `PromptOrder`, `QuestionState::Submitted` and `Questionnaire.pending` | modify: `PromptQueue` with one overlay keyed by `ItemId` | US-7, US-8 |
| Decision not applicable | Silent no-op (`loop_task.rs:1379`). A failed save sends an uncorrelated `Error` | new: `AgentEvent::DecisionRejected` | US-8 |
| Re-applying the surface | Every snapshot re-serialises the prompt and snaps the scroll (`model.rs:1835-1862`) | modify: apply only when `head()` changed | US-2 |
| "Remember" | An unscoped `AddSessionShellRules` followed by a scoped `ToolApproval` (`approval_queue.rs:160`). The child's `RuleWatch` re-check (`loop_task.rs:1578`) approves `Auto` first, so the manual decision becomes a no-op and the note is lost. `route_command`'s ack only means "enqueued" (`root_subagents.rs:193`, `subagents.rs:392`) | modify: one `Decision::Remember`, applied by the owning Session first | US-5 |
| Command shape | `ToolApproval { approved: bool, note }`. `Approver::denial_message` (`tool_item.rs:169-181`). `Clearance::Denied(ToolGate)` | modify: `Decision` enum. `Clearance::Denied` is unchanged | US-5, US-6 |
| Offered rules | `proposals_for` reads `request.shell.offer`, but a parallel `proposals` vector is sent through its own attribute (`approval_queue.rs:114`, `approval.rs:22`) | delete the parallel vector | US-2 |
| Esc on a child prompt | Sends denials and hides the calls. The next Esc falls through to cancelling the root turn (`model.rs:2718-2749`) | modify: the Session stays at the head while it has sent items | US-7 |
| Unsandboxed warning | Shown once per panel lifetime (`approval.rs:126,327`) | modify: a banner pinned under the tab strip, shown until the first shell prompt that showed it goes away | US-2 |
| Approve note persistence | `Approver::Manual { note }` through `Approved → Running → Settled` | reuse | US-6 |

**Regression net.**
- 12 tests in `components/approval.rs` and 12 in `approval_queue.rs`.
- 9 in `components/question.rs` and 6 in `question.rs`.
- 6 in `prompts.rs`.
- About 36 model-level approval and question tests.
- The loop decision and question tests in `tests/agent_loop`.

**Gotchas.**
- The command field `approved:` appears at about 46 sites in 12 files (a count of `ToolApproval {` also hits the unrelated `tool::ToolApproval` request struct). Use test helpers.
- One `question` call holds several questions: several tabs, one `QuestionResponse`.
- `ChildEvent::Event` wraps a plain `AgentEvent`, so the child-to-root signal must be an `AgentEvent` that the root intercepts.

## Architecture

### UI (`src/ui/realm`)

**`PromptPanel<K>`** (`components/prompt.rs`, new). Presentation only; it knows no domain types.
- Input: `set_tabs(chip, Vec<PromptTab<K>>)`, where `PromptTab { key, label, body, options, state }` and `TabState` is `Open`, `Sent`, `Answered` or `Rejected(reason)`. A tab accepts a commit unless it is `Sent`.
- It owns the selected key, a draft per key (highlight and note), the note editor (`Composer::note_editor`), the focus hint, and two `ScrollList`s (the body, and the pinned options) that cache wrapped lines by width and follow the selection once.
- **Reconcile by key.** Drafts for keys that are still present survive. If the selected key disappears, the selection moves to the next tab in the old order, else the nearest earlier one.
- **Arming.** Any change of the selected key, and the prompt gaining the keyboard, disarms the panel. `view()` marks the tab shown once the options and the tab's required rows have been on screen (scrolling down through them counts; jumping to the end does not), and Enter acts 300 ms after that, by the panel's injected clock. Digits and arrows move the highlight once the tab has been drawn (a digit, arrow or Tab before the first frame is ignored, as is a panel squeezed to nothing, and text typed after an early digit puts the highlight back). An Enter, digit or arrow that arrives before the tab is armed restarts the 300 ms wait, so a burst of keys, a held Enter included, has to pause before anything commits. A resize that leaves no option drawn disarms the tab until they are drawn again. While disarmed Enter is ignored, and the footer says to read the rest. Every wrapped row of the command as shown is required (rows are measured grapheme by grapheme with ratatui's own cell widths, so emoji with variation selectors, Lam+Alef or halfwidth katakana cannot push text out of view; a grapheme wider than a whole row is shown as a `\u{…}` escape), as are the rules a remembered approval would store; a width change before the tab arms restarts the reading from the top. Enter counts only with no modifiers held. A commit disarms the panel and moves to the next open tab. The panel never marks a tab sent: `PromptQueue` owns that.
- Keys: ↑/↓ and Ctrl-P/N highlight, digits select, ←/→ and PageUp/PageDown change tab, `Tab` opens the note, Home/End and Ctrl-↑/↓ scroll the body, Esc leaves an open note and otherwise interrupts, Ctrl-C interrupts.
- Output: `PanelOutcome::Commit { key, option, note }`, `PanelOutcome::Interrupt`, or `PanelOutcome::TypeThrough(char)` for a printable key it does not bind. Nothing else leaves the panel.

**Adapters** (plain structs owned by `Model`; each wraps a panel and returns a `PromptEvent`, either a `UiMsg` or a type-through character)
- **`PermissionPrompt`** (`K = ItemId`). It maps the committed option index to `RunOnce`, `AlwaysAllow` or `Deny`.
  - It builds tabs from the Waiting Session's calls, sanitizing command and title text. The options come from `request.shell.offer`.
  - On commit it parses the note into an `ApprovalNote` (the note editor already enforces the length limit).
  - It emits `UiMsg::Decide(ItemId, Decision)`, and `UiMsg::Interrupt` for Esc and Ctrl-C.
  - `V` folds and unfolds a long command unless the note editor has the keyboard. The unsandboxed warning is held by the adapter, and `Model` marks it used up when a prompt that showed a shell command goes away.
- **`QuestionPrompt`** (`K` = question index within the call). It maps the option index to an option or "None of the above".
  - It records answers locally, and an answered tab can be answered again. Once every tab is answered, it emits `UiMsg::QuestionReply` with today's `QuestionResponse`.
  - Esc and Ctrl-C emit a decline. `fail(error)` puts the error on the last answered tab and keeps the answers.
- A small `PromptKeys` component stays mounted at `Id::Approval` and `Id::Question`. It only turns keys into `UiMsg::PromptKey`, which `Model` routes to the adapter on screen.
- Deleted: `ApprovalSurface`, `QuestionPanel`, `Questionnaire`, `QuestionState` and `ApprovalQueue`. `permissions.rs` is unchanged: it word-wraps through ratatui and follows the selection every frame, while `ScrollList` hard-wraps by character and follows once, so sharing it would change how rules and paths wrap.

**`prompts.rs`**
- `waiting_sessions(root, children)` is pure. Per Waiting Session it returns its calls (every `AwaitingApproval` call) first, then one `WaitingQuestion` per `Asked` question call.
- The data types are named `WaitingSession` and `WaitingQuestion` so they do not clash with the adapters.

**`PromptQueue`** (replaces `PromptOrder`, `ApprovalQueue`'s showing state and `QuestionState`)
- It keeps the first-seen order of Waiting Sessions, counting Sessions that only have sent items.
- Overlay: a `HashSet<ItemId>` of decisions and replies already sent (the owner is read from the snapshot). An entry is dropped when a snapshot no longer lists that item as waiting, or when a `DecisionRejected` or `QuestionEvent::Failed` arrives for that id. A generic `Error` clears nothing. A child's `DecisionRejected` is routed to the queue before the child view sees it.
- When a rejected call is no longer waiting (for example `AlreadyDecided`), the UI shows a notice instead of reopening a tab; it reopens the tab only when the call is still waiting (for example `SaveFailed`).
- `head()` returns the session to show, with sent items marked `Sent`. A Waiting Session stays at the head while it has sent items, so Esc on a child prompt whose calls are all sent is a no-op.

**`Model`**
- It re-applies the prompt only when `head()` differs from the last applied one.
- The prompt is drawn in its own band above the composer, sized to content up to 28 rows and placed before the subagent blocks. A permission prompt that cannot get 12 rows takes the whole frame instead, so the command can be read. While a prompt is on screen the poll takes up to eight queued events per tick, so a burst of keys is handled before the next frame; a key that reaches the prompt after the keyboard moved on is forwarded to whoever has it. Over the permissions page it sits at the bottom, and over the agent inspector it covers the foot of the screen.
- Focus moves to a new prompt only from an idle composer or the stream view, not from a draft, the Permissions page or the inspector. Ctrl-O toggles focus from the composer, the Permissions page, the prompt and the inspector. `TypeThrough` moves focus to the composer and types the character there. An interrupt that reaches `Model` while the composer has the keyboard is the composer's own: it clears the draft and never denies calls or cancels the turn.
- `SessionCommand` scoping is unchanged.

### Agent

- **Decisions.** `ToolApproval { tool_item_id, decision: Decision }`.
  - Approve gives `Approved(Manual { note })`.
  - Deny settles the call `Denied`, with the result text `denied by user[: <note>]`. `Clearance::Denied` stays note-free. `Approver::denial_message` is removed.
  - A manual decision for a call that is not `AwaitingApproval`, one that cannot be saved, or one that arrives while the turn is not paused, sends `DecisionRejected { tool_item_id, reason }`. So does a decision for an unknown or stopped child. The rule recheck never sends one.
- **Remember (root call).** The rules are the call's own `request.shell.offer`; the command does not carry them. One prepared clone approves the call `Manual { note }` and adds those rules to the root Session. Then: persist, commit, publish the rules, release the call, and re-check the other waiting calls (they become `Auto`). If adding the rules is refused (the rule limit), the decision is rejected with `RulesRefused` and the call keeps waiting.
- **Remember (child call).** The child loop approves the call `Manual { note }`, persists and releases it, then sends `AgentEvent::RememberRules(rules)`. The root's `forward_child_event` consumes it and applies `SessionRuleChange::Add`, which persists and publishes; the rules handle is threaded to every path that forwards child events. Because the approval comes first, the child's own re-check cannot claim the call. If applying the rules fails, the call stays user-approved and the root reports an `Error`.
- **Questions.** `answer_question` accepts any `Asked` question in the open turn, found with `Session::asked_questions()`. The singular `asked_question()`, which encoded the UI's approvals-first order, is removed.
- `AddSessionShellRules` stays for `/permissions` only.

### Where untrusted input is parsed

- Model text is sanitized when the adapters build tabs.
- `ApprovalNote` is parsed in the adapter on commit.
- Rules are already `PermissionRule`. `Remember` carries none; the agent takes them from the call's own `request.shell.offer`.
- The agent re-validates every decision and reply against Session state.

### Seams and tests

| Seam | Tested through |
|---|---|
| `PromptPanel` | `TestBackend` with `K = &str`: the tab strip at 80×24, the footer visible, digit select, commit, disarm after a commit or reconcile, re-arm after `view`, modifiers ignored, `TypeThrough` for unbound keys, notes surviving a reconcile |
| `prompts()` and `PromptQueue` | Session fixtures in, `head()` out: the overlay, a rejection affecting only its own id, order kept while items are sent, a child whose calls are all sent |
| Adapters and `Model` | `UiHarness`: keys in, commands out. Focus with a draft, typing then Enter sending nothing, Ctrl-O, Esc from the composer sending nothing, "always allow" sent as one command, a second Esc on a child sending nothing |
| Agent | `tests/agent_loop`: commands in, snapshots and events out. Remember on root and child (`Manual { note }`, rules on root, others `Auto`), `DecisionRejected` for denying an approved call, answering any asked question |

## API Design

### Commands (UI → Agent)

```rust
Command::ToolApproval { tool_item_id: ItemId, decision: Decision }   // replaces approved + note

enum Decision {
    Approve  { note: Option<ApprovalNote> },
    Remember { note: Option<ApprovalNote> },   // approve + add the call's own offered rules
    Deny     { note: Option<ApprovalNote> },
}
```

- `Remember` is only valid for a call that offers rules; otherwise it is rejected with `RulesRefused`. It carries no rules: the agent reads them from the call's `request.shell.offer`.
- A child's decision is still `SessionCommand { child, ToolApproval { … } }`.
- `AddSessionShellRules`, `RemoveSessionShellRule` and `QuestionResponse` are unchanged.
- Tests use the `approve(id)`, `deny(id)` and `remember(id)` helpers.
- The request struct a tool supplies for approval is `ApprovalRequest` (`tool::context`), not `ToolApproval`, so it no longer shares a name with this command.

### Events (Agent → UI)

```rust
AgentEvent::DecisionRejected { tool_item_id: ItemId, reason: DecisionRejection }
enum DecisionRejection { AlreadyDecided, NotWaiting, SaveFailed, RulesRefused }
```

- A child's rejection arrives wrapped in `SessionEvent { session_id, … }`.
- For `AlreadyDecided` the UI shows "that call was already decided and can no longer be changed"; it does not remember which decision it sent.
- `QuestionEvent::Failed` is unchanged, and it also clears its id in the overlay.
- A generic `Error` no longer touches prompt state.

### Internal (child → root)

- `AgentEvent::RememberRules(Vec<PermissionRule>)` is sent by a child loop only after its `Remember` decision has been persisted and released.
- The root consumes it and never forwards it to the UI. The child's snapshot may arrive before or after it.
- If applying it fails, the root sends `Error`. The call stays approved by the user, and the rule is missing, just as a failed `/permissions` add is today.

### UI messages (internal)

- `UiMsg::Decide(ItemId, Decision)` replaces `ApprovalDecide` and `ApprovalRemember`.
- `UiMsg::QuestionReply` is unchanged.
- `UiMsg::FocusPrompt` is the Ctrl-O toggle, and `UiMsg::PromptKey(KeyEvent)` carries a key to the prompt that has the keyboard.
- Panel contract:
  - `PromptTab<K> { key, label, banner, body, required_lines, options: Vec<PromptOption>, state: TabState }`; `banner` carries the ADR-0001 warning and `required_lines` is how many leading body lines must be read before the tab arms.
  - `enum TabState { Open, Sent, Answered, Rejected(String) }` is set by the adapters from the queue overlay.
  - `enum PanelOutcome<K> { Commit { key: K, option: usize, note: String }, Interrupt, TypeThrough }`; `TypeThrough` has no character because the model forwards the original key.

### Errors

- A decision that does not apply gets `DecisionRejected`; it is never a silent no-op.
- A reply to a question that is not `Asked` gets `QuestionEvent::Failed`.

## Data Model

There is no persisted format change; it stays `miso-session-v4`.
- `Approver::Manual { note }` already carries an approve note to the result.
- A deny note lives only in the result text.
- `Clearance::Denied(ToolGate)` is unchanged.
- `Remember` records `Manual { note }`, and the rules are stored with the root Session's shell rules, as today.

UI state is in memory only: `PromptQueue` (Session order and overlay) and the panel's per-tab drafts.

## Trade-offs

**Alternatives considered**
- Fixing the two High bugs on today's panels only: the list, scroll and footer code would stay copied three times and keep drifting.
- One merged strip of permission and question tabs: a model question would sit beside permission tabs.
- A concrete panel matching on a kind enum: both commit rules would live in the widget, so its tests would need both domains.
- A Review tab with submit-at-end: it does not fit decisions that are final one at a time.
- "Remember" as two commands, with the root waiting for the child to apply: the coordinator's ack only means "enqueued", so this needs a new ack path at about the same cost as `RememberRules`, and its ordering is less explicit.
- Arming on render alone. It does not stop a double-tap: the run loop draws a frame between any two key events, so the next call is re-armed after one frame. A 300 ms dwell after any selection change, and batching queued keys while a prompt is on screen, close that.

**Why this wins.** The widget owns how prompts look, the adapters own what a commit means, and the agent owns whether it applies. Every decision and reply is correlated by `ItemId` in both directions. "Always allow" is one decision, applied by the owning Session before any rule can race it.

**Known limits**
- A user who deliberately pauses 300 ms between Enters while a series of calls scroll past can still approve them one by one. A held Enter or a burst of keys cannot: each key that arrives early restarts the wait.
- `permissions.rs` keeps its own list and wrap code (see Adapters).
- A prompt that appears while the user has a draft needs Ctrl-O to answer.
- `j`/`k` no longer move the selection in the question prompt.
- Calls already allowed by rules are not shown.
- The full-screen approval page is gone, except as a fallback on small terminals, and only while the prompt has the keyboard (otherwise the composer stays in view). Long commands rely on the 12-line clip, `V`, and scrolling: the tab does not arm until the command as shown has been on screen. Accepted risk: lines past the 12th are announced ("N more lines, press V") but not required, so a command with a harmless first 12 lines can carry its payload on line 13. Reconsider if commands over 12 lines become common in practice.
- About 50 prompt tests are rewritten. `Questionnaire` and its tests are deleted. About 46 `approved:` sites change.
- `RememberRules` is an `AgentEvent` that travels only from a child to the root.

## Open Questions

None blocking.
- The startup banner for the unsandboxed warning (miso-1n2.5) stays out of scope.
- The miso-u1pb cleanup items become plan tasks:
  - the unused `ChildChange::Updated.settled`
  - the dead locals at `model/tests.rs:6791,7068,7093`
  - `UiHarness` tests reading `approval_active()` / `approval_calls()`
  - the comment at `app.rs:468`
  - the constant "awaiting decision" label
- The old `plan.json` is replaced by a new `spec-plan` run.
