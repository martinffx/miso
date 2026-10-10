# Shared Prompt UI

One prompt panel for tool approval and the question tool: a tab strip, numbered options with descriptions, a pinned footer, and a note on any answer.

## Problem

The tool-approval prompt and the question tool both ask the user to pick one of a few options, but they are two separate UIs.

- The approval panel is a bespoke batch page with `A` / `D` / `R` keys. Its scrolling was hand-rolled and hid the proposed rules and the footer on small terminals.
- Pressing `R` ("approve and don't ask again") adds a rule, and the agent then approves every other waiting call that matches. The user never reviewed those calls, and the UI offers no way to deny them one at a time.
- The question panel already has the better idiom (numbered options, per-option notes, wrap-aware scrolling), but the same logic is copied in `approval.rs` and `permissions.rs`, so the panels drift apart.

Who has the problem: anyone approving shell commands or answering a model's questions in the terminal UI.

## Scope

**In scope**
- A shared `PromptPanel` used by the question tool and by tool approval.
- A tab strip, a Review step, notes on approval answers that reach the model.
- Removing skipping from the question tool.

**Out of scope**
- Moving `/model`, `/mode`, `/theme`, `/agents`, `/help` and the `/permissions` panel onto the panel (separate work).
- The `read_roots` missing-directory policy.
- The `cd` guard and non-POSIX-shell fixes for shell permission rules (small; handled on the shell-permissions branch).
- A "view full command" row and a Submit tab for questions.

## User Stories

- **US-1 (must)** As a user, I get one consistent prompt for approvals and questions: a tab strip (☐ unanswered, ✔ answered), numbered options with descriptions, a pinned footer, and scrolling that keeps the selected option visible.
  - ↑/↓ and j/k move, digits jump to an option, ←/→ switch tabs, `Tab` opens a note, Enter commits, Esc cancels.
- **US-2 (must)** As a user answering a model's questions, I see every question as a tab and can jump between them.
  - Existing behaviour is unchanged except that skipping is removed: every question must be answered, "None of the above" (with a note) is the explicit non-answer, and Esc cancels the whole prompt. "Skip unanswered?" goes away.
- **US-3 (must)** As a user approving shell commands, each call that needs a decision is a tab with options `1 Run once`, `2 Run, and always allow <rules>` and `3 Deny`.
  - Option 2 appears only when a rule can be offered, never for a command that leaves the workspace.
  - There is no "Type something" row, and the `A`/`D`/`R` keys are gone.
  - The header chip names the owner and "n of m". The unsandboxed-command warning is shown once per session on the chip line.
- **US-4 (must)** As a user, a final Review tab summarises my answers. Enter there submits only when every question is answered; otherwise it jumps to the first unanswered tab.
- **US-5 (must)** As a user, I can press `Tab` to add a note to any approval answer, and the model sees it.
  - Deny: `denied by user: <note>`. Approve: `User note: <note>` appended to the command's result.
- **US-6 (must)** As a user on an 80×24 terminal, the footer and the selected call's options stay visible. The existing 12-line command clip and the `V` toggle stay, rendered by the approval adapter as part of the body.
- **US-7 (should)** As a user, a real permission prompt looks different from a model-written question, so a question cannot pass as an approval. The chip is set by miso, never by the model.

Calls already approved by existing rules (Default, Config or Session) are not prompt questions. They appear as one body line ("N more commands already allowed by your rules") and run. Denying such a call from the prompt is not supported.

## Constraints

- No C dependencies; Rust with tuirealm/ratatui, as today.
- Parse-don't-validate and impossible states unrepresentable (ADR-0003). Tests at component boundaries.
- Old session files must load unchanged.
- Text from the model (question text, options, commands) is untrusted and is sanitized before display.

## Context

| Concern | Existing | Decision | Requirement |
|---|---|---|---|
| Wrap-aware list with a one-shot scroll-to-selection | `components/question.rs:67-214`; copies in `approval.rs:273-319` and `permissions.rs:167-179` | modify (extract) | US-1 |
| Numbered options, per-option notes, note editor | `QuestionPanel`, `Composer::note_editor` | reuse | US-1, US-5 |
| Tab strip | none (the title shows `2/3`) | new | US-1, US-2, US-3 |
| Pinned footer | question panel (2 rows); approval panel since this branch | modify (one implementation) | US-6 |
| Question draft state (`Questionnaire`: confirmed, editing, omissions, `Skipped`) | `ui/realm/question.rs` | delete: the panel owns drafts and skipping is removed; the adapter builds `QuestionResponse` at submit | US-2 |
| Approval batches, owners, proposals | `ui/realm/approval_queue.rs` | reuse; command builders gain `note` | US-3, US-5 |
| Per-call approval and remember commands | `command_for`, `remember_commands`, `confirm_command` | modify | US-3 |
| Denied text the model reads | `loop_task.rs` `decide_tool_calls`; `ToolResult::Denied` renders as "Denied: …" | modify (append the note) | US-5 |
| Where an approve note lives until the result is built | none | new: `note` carried by the tool item gate | US-5 |
| Session persistence | `deny_unknown_fields` on `ToolItem` and `ToolResult`; golden fixtures in `session_store` | modify with `#[serde(default, skip_serializing_if = "Option::is_none")]` | back-compat |

**Regression net.** The question panel's tests (9), the draft-model tests, and the ten model-level question tests keep behaviour pinned. The panel tests that assert the omissions prompt are removed with the feature. Approval has about 30 tests across `approval.rs`, `approval_queue.rs`, `model/tests.rs` and the loop rule tests. The golden session fixtures prove old files load.

**Gotchas.**
- A panel test pins the exact number of re-wraps, so the width-keyed wrap cache must survive the extraction.
- `Command::ToolApproval` is built or destructured with fields at about 27 sites (about 4 production, about 23 tests); the other 5 mentions are `{ .. }` patterns.

## Architecture

### `PromptPanel<K, V>` (new, `src/ui/realm/components/prompt.rs`)

A tuirealm component that owns presentation only: the tab strip, the highlight and note for each tab (kept while the user moves between tabs), the note editor, the wrap cache, the one-shot follow-selection, the pinned footer and key mapping. It knows nothing about questions, approvals or commands. It never sees a `Command`.

- Keys are internal: ↑/↓, j/k, digits, ←/→, `Tab` and typing change only what is on screen.
- It emits exactly one outcome: a submitted list of answers, or a cancel.
- The Review tab is built by the panel from the current answers. Submit is blocked until every question has an answer.
- When the consumer pushes new data while the panel is open (for example another agent's rule approved a waiting call), questions are matched by `key`. Removed questions drop out and the other drafts are kept.

### Adapters (thin, one per consumer)

- `QuestionPrompt` = `PromptPanel<usize, QuestionChoice>`. Options are the model's options plus "None of the above". On submit it builds the existing `QuestionResponse` and sends `Command::QuestionResponse`.
- `ApprovalPrompt` = `PromptPanel<ItemId, ApprovalChoice>` with `enum ApprovalChoice { RunOnce, AlwaysAllow(Vec<PermissionRule>), Deny }`. On submit it sends, per answer, an unscoped `AddSessionShellRules` (for `AlwaysAllow`) and a scoped `ToolApproval { approved, note }`, then `ExecuteApprovedTools`. Nothing is sent per keypress.
- Which options exist, what a choice means, and owner scoping stay in the adapters and `ApprovalQueue`. `ApprovalQueue`, the owners and the proposal parsing are unchanged.

### Where things live

| Concern | Lives in |
|---|---|
| How the prompt looks and how keys behave | `PromptPanel` |
| Which options exist and what a choice means | the two adapters |
| Batches, owners, proposals | `ApprovalQueue` (unchanged) |
| Sending commands | `model.rs` (unchanged) |
| Note persistence and delivery to the model | the agent: `Session`, the tool item gate, projection |

### Seam and tests

`PromptPanel` is tested through its data in and its outcome out, rendered with `TestBackend`, with no agent: tab strip, 80×24, wrapped lines, digit jump, note editing, the re-wrap count, Review blocking. The adapters are tested at the model boundary through the commands they send, using the existing question and approval model tests.

## API Design

### Panel contract (UI-internal)

```rust
struct PromptQuestion<K, V> { key: K, title: String, body: Vec<String>, options: Vec<PromptOption<V>> }
struct PromptOption<V> { value: V, label: String, description: Option<String> }
struct Selection { index: usize, note: Option<String> }
struct PromptAnswer<K, V> { question: PromptQuestion<K, V>, selection: Selection }
// answer.question.key, answer.chosen() -> &V, answer.selection.note

// PromptPanel::new(chip, Vec<PromptQuestion>) ... submits Option<Vec<PromptAnswer>>
//   None = the user cancelled.
```

The input has no selection state. A prompt is fully answered or cancelled, and `PromptAnswer` makes "answered" a type: it holds a `Selection`, not an `Option`.

### Agent command (the only protocol change)

```rust
Command::ToolApproval {
    tool_item_id: ItemId,
    approved: bool,
    note: Option<ApprovalNote>,   // new; None = no note
}
```

`ApprovalNote` is parsed once at the UI boundary: trimmed, non-empty, and no longer than a question note. `note: None` is added at the 27 field-naming sites; tests use a single helper. `ExecuteApprovedTools`, `ApprovalBatch`, `ApprovalCall`, `ApprovalDecision` and `QuestionResponse` are unchanged.

### Errors

The panel has no error outcomes. A note over its length limit keeps the note editor open, as the question panel does today.

## Data Model

A `note: Option<ApprovalNote>` travels with the tool item's gate through `Approved` → `Running` → `Settlement`, so it survives until the result is built, and is serialised only when present. The deny message becomes `denied by user: <note>`. For an approved call the result text gets `\n\nUser note: <note>` appended when the model output is built.

Old sessions have no `note` and load unchanged; the golden round-trip stays lossless. Unsent highlights and notes are UI state and are discarded when the prompt closes. No database or migration.

## Trade-offs

**Alternatives considered**
- Shared render helpers only: lowest risk, but key handling and note behaviour would still be duplicated and the prompts would drift again.
- A `Prompt` trait with a generic panel: leaks both consumers' state machines into the panel and needs a fake to test.
- Events for every key press, then for a reduced set: highlight, tab and note changes are internal panel state; only submit and cancel concern the consumer.
- A skip flag or policy enum: unnecessary once skipping is removed.
- Separate question and approval types: they share one idiom, and the chip prevents a model question passing as a permission prompt.

**Why this wins.** One panel, one data type in and one out, and adapters that only translate. The existing question and approval tests are the safety net for the extraction.

**Known limits**
- The question tool loses "Skip unanswered?"; "None of the above" with a note is the explicit non-answer.
- Decisions reach the agent only on submit, so a crash mid-review loses unsent choices, and a rule chosen on one tab no longer approves other tabs live.
- Calls already approved by existing rules cannot be denied from the prompt.
- `Questionnaire` and its tests are replaced by panel tests.
- The `ToolApproval` note adds a field at about 27 construction sites.

## Open Questions

None blocking. Build order proposed for planning: (1) extract `PromptPanel` and move the question tool onto it, with the existing model-level question tests as the net; (2) rebuild approval on it; (3) add the note across the protocol and persistence.
