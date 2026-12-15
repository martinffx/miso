# Auto Approval by a Decision Model

## Problem

- Every Shell Call that a Permission Rule does not cover stops the turn on a Permission Prompt
  until the user decides it. In long or unattended work the user is the bottleneck.
- Permission Rules (ADR-0004) help only for commands known in advance; they cannot judge whether
  a new command fits the task.
- Today the user either answers every prompt or writes broad rules by hand.

## Scope

- **In scope:**
  - A configured Decision Model (`decision_model` in `miso.toml`) that rules on every call that
    would otherwise prompt: Approve, Deny (with a reason) or Escalate (to the user, with a reason).
  - Auto Approval as a per-root-Session toggle (`/auto`), defaulting from `auto_approval` in
    config, followed live by the Session's Subagent Runs.
  - Hiding the Permission Prompt while a call is under review, and showing the reason on
    escalation and denial.
  - Saving both keys through `/config`.
- **Out of scope:**
  - Gating tools that do not gate today (edit, write, subagent and the rest never prompt).
  - The Decision Model adding Session Rules ("don't ask again").
  - Configurable rubric, timeout or reasoning effort for the Decision Model.
  - Several Decision Models, or tiered escalation between models.
  - Any sandbox. Auto Approval is not a security boundary (ADR-0004).

## User Stories

- **US-1 (must)** As a user, I want a Shell Call that would prompt me to be judged by the Decision
  Model when Auto Approval is on, so I'm interrupted less.
  - Given Auto Approval is on, when a call would prompt, then no Permission Prompt shows while it
    is Reviewing, its tool row shows "reviewing…", and the Mode Line shows Auto Approval is on.
  - Given a Reviewing call, when the Decision Model approves, then the call runs and renders like
    any approved call.
  - Given a Reviewing call, when the Decision Model denies, then the call settles Denied, the
    model reads `denied by decision model: <reason>`, and the transcript shows that text.
  - Given a Reviewing call, when the Decision Model escalates, errors, replies with something
    unparseable or exceeds the 30 s timeout, then the Permission Prompt shows with the reason
    (or the failure) above the command, and the user decides as today.
  - Given a call the Workspace Guard prompts for, when Auto Approval is on, then it is reviewed
    like any other prompting call.
- **US-2 (must)** As a user, I want to toggle Auto Approval per Session with `/auto`, defaulting
  from `auto_approval` in `miso.toml`, so I choose when to hand off.
  - Given no `decision_model`, when the user runs `/auto`, then it is refused with
    "set decision_model to use auto approval"; and `auto_approval = true` in config starts
    new Sessions off with the error "auto_approval disabled: set decision_model". Given a `decision_model` whose provider has no credentials, `/auto` is
    refused with that reason.
  - Given calls waiting on the user that were never reviewed, when Auto Approval turns on, then
    each (in the root and in Subagent Runs) starts a review. Escalated calls stay with the user.
  - Given Reviewing calls, when Auto Approval turns off, then all reviews (in the root and in
    Subagent Runs) stop and escalate.
  - Given a Subagent Run, when the root's toggle changes, then the child stops any active review
    immediately on turn-off and follows the new value on waiting and future prompting calls.
  - Given a resumed Session, then its toggle is what it was when saved.
- **US-3 (must)** As a user, I want a call under review to behave like a call waiting on me for
  interrupts and recovery, so review never grants authority on its own.
  - A Reviewing call counts as executing, so a daemon root with no Client attached stays open
    until the ruling; an Escalated call does not, so that root may then close.
  - A user decision on a Reviewing call applies (first decision wins) and the model's later
    ruling is dropped.
  - An interrupt withdraws a Reviewing call as `Unanswered` and stops its review.
  - A Session recovered after a crash ends every waiting call, Reviewing or not, as
    `Unanswered`, never Approved (today's recovery, unchanged).
- **US-4 (should)** As a user, I want `/config` to view and save `decision_model` and
  `auto_approval`.

## Constraints

- Hard UI / Agent / Provider split (ADR-0008): the UI reads Auto Approval and review state from the
  published Session only and sends Commands; the Decision Model is reached only through
  `trait Provider`.
- A Session changes only through Deciders and Session Events (ADR-0011); no-ops publish nothing
  (ADR-0012).
- Untrusted input is parsed once at the boundary (ADR-0003): config keys at load, the Decision
  Model's reply at `Ruling::parse`.
- Approval authority is never restored by recovery (agent `CONTEXT.md`).
- Daemon protocol (ADR-0015): requests name their target; approvals are shared Session state and
  the first decision wins.
- Files stay under 1000 lines. `src/agent/agent_loop.rs` is at 983 and
  `src/agent/types/tool_item.rs` at 941, so new logic goes in new modules.
- Not a security boundary (ADR-0004). The Decision Model can be swayed by text in the user's
  request or the assistant's messages.

## Context

### How approval works today

1. `ShellTool::approval_for` (`src/agent/tools/shell.rs:65-83`) evaluates the command with
   `ShellPermissions::evaluate` (`src/agent/shell_permissions.rs:376-398`): an unparseable command
   prompts; a Workspace Guard hit prompts with no offer; otherwise every segment must match a
   Permission Rule or the call prompts with an exact-segment offer.
2. A `GateRequest` with an `ApprovalRequest` parks the call in the scheduler as
   `Stage::AwaitingApproval` (`src/tool/scheduler.rs:521-527`). `Prepared` reaches the loop and
   `prepare_provider_tool` (`src/agent/types/tool_deciders.rs:106`) records
   `ToolItemLifecycle::AwaitingApproval(ToolGate)` (`src/agent/types/tool_item.rs:320`).
3. `Session::awaiting_approvals` is the Prompt; the UI's Permission Prompt
   (`src/ui/realm/components/permission_prompt.rs`) sends `Action::ToolApproval` with a
   `Decision { Approve | Deny | Remember }` (`src/agent/protocol.rs:164-203`).
4. `prompt_decisions::decide_with` (`src/agent/agent_loop/prompt_decisions.rs:136-225`) applies a
   `Ruling` in one draft. `recheck` already approves calls that a rule change now permits, as
   `Approver::Auto`; a non-manual ruling for a call that is no longer waiting is skipped silently.
   That is how first decision wins is kept against a racing user.
5. `Approver { Auto, Manual { note } }` (`tool_item.rs:172`) travels into the call's `Clearance`.

### Research

| Concern | Existing solution | Decision | Current requirement |
|---|---|---|---|
| Waiting call state | `ToolItemLifecycle::AwaitingApproval(ToolGate)` | modify: the waiting variant carries `GateReview` | prompt hidden while judging; reason on escalation (US-1) |
| What prompts the user | `Session::awaiting_approvals` | modify: skip `Reviewing` calls | prompt hidden until escalated (US-1) |
| Applying a ruling | `decide_with` + `Ruling`; `recheck`'s silent non-manual path | modify: model approve and deny use it | Approve/Deny; first decision wins (US-1) |
| Who approved | `Approver { Auto, Manual }` | modify: add `Model` | attribution (US-1) |
| Denial text | `Ruling::denial_message` | modify: model denial text | model reads the reason (US-1) |
| Async result into the loop | `tokio::select!` arms in `agent_loop.rs:466` | modify: one arm for review outcomes | rulings arrive asynchronously (US-1) |
| One-shot model call | `Provider::stream`, `PromptProjection`, `CallSettings`, `ProviderPool` in the loop | reuse | judge a call (US-1) |
| Config | `Config.model: ModelId`; `SettingKey` / `Setting` (`src/config/settings.rs`) | new: `decision_model`, `auto_approval` | unset model disables (US-2, US-4) |
| Toggle across subagents | Session Rules on `SessionKind::Root`, read live through a watch (`rule_watch.rs`, `LoopRules`) | modify: root holds the toggle; children watch it | per-Session, subagents follow (US-2) |
| Client surface | slash registry (`src/command/registry.rs`), Mode Line (`views/footer.rs:75-86`, `views/mode_line.rs`, `components/mode_line.rs`), Permission Prompt | new: `Action::SetAutoApproval`, `/auto`, badge; modify prompt | toggle, visible escalation (US-1, US-2) |
| Recovery | recovery deciders never restore authority | reuse unchanged: waiting calls, Reviewing or not, end `Unanswered` | crash safety (US-3) |
| Workspace Guard | `evaluate` returns `Prompt { offer: [] }` | reuse unchanged | guarded calls reviewed (US-1) |

### Gotchas

- Only Shell Calls attach an `ApprovalRequest`, so only they are ever reviewed.
- `Approver::Auto` means "a Permission Rule"; a model approval needs its own variant.
- ADR-0004 says nothing records why a call skipped approval. Model rulings are recorded and
  shown, which ADR-0016 amends.
- The Prompt Timeout in the glossary has no implementation; the review timeout is separate and
  only escalates.

### Terminology

- **Decision Model**: the Model named by `decision_model` that rules on waiting calls. Not
  "Decider", which already names the Session's side-effect-free event functions.
- **Auto Approval**: the per-root-Session toggle. Not "auto mode", since Mode already names the
  prompt selection (`code`, `plan`, `review`).
- **Ruling**: the Decision Model's answer: Approve, Deny(reason) or Escalate(reason).
- **Review**: a Decision Model call in flight for one waiting call. A waiting call's review state is
  `Manual` (waiting on the user, never reviewed), `Reviewing` or `Escalated(reason)`.

These are recorded here; the owning `CONTEXT.md` files are updated during implementation.

## Architecture

### Flow

1. The scheduler emits `Prepared` for a gated call; `prepare_provider_tool` records it as
   `AwaitingApproval { gate, review: Manual }`, unchanged otherwise.
2. Once the response is complete and the loop is Idle, `drive_loop` tracks `last_review_session`
   (compared by `Same`) and, whenever `state.call.stage() == CallStage::Idle` and the Session
   changed, runs:
   - `recheck` over `gated_calls()`, so a Permission Rule clears a call whatever its review state;
   - if Auto Approval is on, `begin_review` (Manual → Reviewing) for every remaining `Manual` call;
   - `Reviews::sync`, which runs after those transitions whenever the Session changed (including
     when `gated_calls()` becomes empty after a user decision, rule clear, or interrupt) to start a
     review for each Reviewing call that has none and abort reviews whose call is no longer
     Reviewing, then updates `last_review_session`.
3. The review task resolves the Decision Model's provider, then streams it once under a 30 s
   timeout and parses the reply into a `Ruling`; any error or the timeout is `Escalate`.
4. Outcomes come back as `(ItemId, ticket, Ruling)` on one `select!` arm guarded by
   `stage == Idle`, so no decision is applied while a response streams. The arm calls
   `agent_loop/review_outcomes.rs`, which drops the outcome unless Auto Approval is still on, its
   ticket is current, and the call is still Reviewing, then:
   - `Approve` → `decide_with(Ruling::Approve(Approver::Model))`.
   - `Deny(reason)` → `decide_with(Ruling::Deny(Denial::Model(reason)))`.
   - `Escalate(reason)` → the `escalate_review` decider; the call joins the Prompt.
5. A user decision on any waiting call, Reviewing or Escalated, is an ordinary manual decision
   (first decision wins, ADR-0015); the next `sync` aborts the now-orphaned review.

### `src/agent/auto_approval.rs` (new)

One job: turn a waiting call into a Ruling.

- **`ReviewRequest::from_session(&Session, ItemId) -> Option<ReviewRequest>`**, pure. It holds
  the canonical command, the resolved interpreter, the Workspace Root, the latest User Turn text
  (plus any queued steering, labelled as such) and the assistant text since it, each bounded.
  Tool outputs are never included. In a Subagent Run the latest User Turn is the model-written
  assignment, not the user's request; this gap is accepted and recorded in ADR-0016.
- **`Ruling::parse(&str) -> Ruling`**, pure, at the untrusted seam. It trims surrounding
  whitespace and accepts only the strict JSON object in API Design (`#[serde(deny_unknown_fields)]`,
  no markdown code fences or trailing text); anything else is `Escalate("unreadable ruling")`.
  `reason` is optional on `approve` (ignored if present); on `deny` and `escalate`, a missing or
  whitespace-only `reason` becomes `"no reason given"`, and reasons over 500 Unicode scalar values
  (`chars`) are truncated to 500 chars via `ReviewReason::from_model_text`. `ReviewReason::parse` /
  `TryFrom<String>` (used at serde/load) stays strict: trimmed, non-empty, `<= 500` chars.
- **`Reviews`**, the IO edge. A `tokio::task::JoinSet` of review tasks, one per `ItemId`, each
  with a ticket. `sync(&Session)` starts and aborts as above; `next()` is a select arm that pends
  while empty. Each task builds the `PromptProjection` (fixed rubric and one user message, no
  tools) and drains `Provider::stream` for text until `Done` or `Error`. The 30 s clock starts
  once the provider has resolved.

### Session domain (`src/agent/types`)

- The waiting variant carries the review state:
  `AwaitingApproval { gate: ToolGate, review: GateReview }` with
  `enum GateReview { Manual, Reviewing, Escalated(ReviewReason) }`. One enum, not a bool plus an
  optional reason. `ToolGate` is unchanged, so approved and settled records never carry review
  state. `GateReview` and its transitions live in a new file under `src/agent/types/tool_item/`.
- New Deciders, valid only while the call is `AwaitingApproval`:
  - `begin_review(id)`: Manual → Reviewing.
  - `escalate_review(id, reason)`: Reviewing → Escalated.
- `Session::gated_calls()` is today's `awaiting_approvals()` (complete response, any review
  state); `Session::awaiting_approvals()`, the Prompt, becomes `gated_calls()` minus Reviewing.
- `Approver::Model` is new and carries no note; a model approval renders like any approval.
- `assistant_executing` counts a Reviewing call as executing; Manual and Escalated do not.
- Recovery is unchanged: it cancels every waiting call as `Unanswered`.

### Toggle

- `SessionKind::Root` gains `auto_approval: bool`, folded from `SessionField::AutoApproval`
  beside `Shell` and `Model`, and compared by `Same`. `SavedDefaults` (`src/config/settings.rs`)
  gains `decision_model: Option<ModelId>` and `auto_approval: bool`.
- New root Sessions (`Host::start_root` in `src/daemon/host.rs`, when `StartupSession::New`) and
  `/clear` (`begin_fresh_session` / `LiveSession::begin_new_session`) initialize
  `SessionKind::Root.auto_approval` from live `SavedDefaults`: `true` iff `saved.auto_approval` is
  true, `saved.decision_model` is `Some`, and that provider has local credentials. When
  `saved.auto_approval` is `true` with a `decision_model` whose credentials are missing, the
  Session starts with `auto_approval = false` and reports the reason once via `LiveChange::Error`.
  Resumed Sessions keep their stored `auto_approval` value.
- `Action::SetAutoApproval(bool)` on the root commits the field, then writes the toggle `watch`.
  Turning it on reviews `Manual` calls at the next iteration; turning it off escalates every
  Reviewing call with `"auto approval turned off"` (the next `sync` aborts their reviews). `/clear`
  and loop activation re-seed the watch.
- If `config_saves` publishes a `ConfigState` whose `decision_model` was cleared to `None` while the
  root's `auto_approval` is `true`, the root turns `auto_approval` off, escalates every
  `Reviewing` call with `"decision_model cleared"`, and updates the toggle watch.
- A cloneable `AutoApproval` handle (the toggle `watch::Receiver<bool>`, a provider resolver built
  from `ProviderPool`, and a `ConfigFollow` / `watch::Receiver<Arc<ConfigState>>` reading live
  `saved.decision_model`, with a static fallback for bare test loops) sits in `LoopWiring`.
  `CoordinatorConfig` passes it to every child, next to `shell_rules`.
- A `ToggleWatch` (mirroring `RuleWatch` in `src/agent/agent_loop/rule_watch.rs`) watches the
  toggle receiver in `drive_loop` (`select!` arm guarded by `stage == CallStage::Idle &&
  toggle_watch.is_active()`). When a child loop sees the toggle turn off, it escalates every
  `Reviewing` call with `"auto approval turned off"` and `Reviews::sync` aborts their tasks; when
  it turns on, the loop-top pass begins reviews for any `Manual` calls. `LoopRules` is untouched.
  Only the root writes the toggle.

### UI

All of it reads the published Session.

- `/auto` is a Client built-in that sends `SetAutoApproval(!current)` to the root. On refusal,
  `PendingReplies` (`src/ui/store/agent/replies.rs`) watches `SetAutoApproval` rejections and
  `src/ui/realm/steps.rs` displays `AutoApprovalUnavailable`'s reason as a failure notice to the
  Client that sent `/auto`.
- The Mode Line (`views/mode_line.rs`, `views/footer.rs`, `components/mode_line.rs`) shows an
  `auto` badge while the root's Auto Approval is on.
- A tool row whose review is `Reviewing` shows "reviewing…" (`views/projection/block.rs`, `item.rs`).
- The Permission Prompt (`prompt_queue.rs`, `permission_prompt.rs`) shows an `Escalated` reason
  above the command.
- The Config Panel (`config_prompt.rs`) lists `decision_model` and `auto_approval` on its
  `Permissions` tab: `auto_approval` uses an `on` / `off` `Values` picker (does not require
  restart), and `decision_model` uses an inline text editor pre-filled with the current `ModelId`
  (blank clears it to `None`, valid `<provider>/<model>` saves `Some(id)`, invalid shows the parse
  error inline).

### Where things live

- Business logic: `auto_approval.rs` (request building, parsing), Deciders in `agent::types`.
- IO: `Reviews` (provider calls and timeout) and the agent loop wiring.
- Untrusted input parsed at: `Ruling::parse` (model reply), config load (`decision_model`,
  `auto_approval`).

### Test seams

- `ReviewRequest` and `Ruling::parse`: pure unit tests (bounds, no tool output, every reply shape,
  garbage).
- Deciders: unit tests for each transition and refusal, serde round trips with and without
  `review`, an old record loading as `Manual`, a Session saved mid-review recovering Unanswered,
  and executing true for Reviewing and false for Escalated.
- Loop behaviour: the existing agent loop harness (`agent_loop/harness.rs`) with a fake Provider
  serving both the main and Decision Model calls. Assert on the published Session and the
  Session Log for approve, deny, escalate, timeout, user-wins race, stale ticket, interrupt during
  review, a rule added during review, a ruling held until Idle, an unattended daemon root staying
  session, and a child following the root's toggle (turning off mid-review stops and escalates the
  child's Reviewing call; turning on starts a review for a child's waiting Manual call) and
  clearing `decision_model` via `/config` turning Auto Approval off.
- UI: component tests for the Mode Line badge, the reviewing row, and the escalation reason in the
  Permission Prompt; Client tests (`submit.rs`, `replies.rs`, `steps.rs`) for `/auto` and its
  refusal notice; Config Panel tests for `auto_approval` and `decision_model` editing/clearing.

### Modules grown

| Module | Gains |
|---|---|
| `src/agent/agent_loop.rs` (983 lines) | the loop-top sync, `review_outcomes` and `toggle_watch` `select!` arms, and the `SetAutoApproval` dispatch; room made first by moving the settle and rule-change helpers into their own modules |
| `src/agent/agent_loop/review_outcomes.rs` (new) | applies outcomes, `config_saves` clearing, and the toggle's on/off effects |
| `src/agent/agent_loop/prompt_decisions.rs` | `Denial::{User, Model}`, an explicit who-decided match in place of `is_manual`, model denial text, `recheck` over `gated_calls()` |
| `src/agent/types/tool_item.rs` (941 lines) | the `review` on `AwaitingApproval` and `Approver::Model`; test fixtures move to a submodule first |
| `src/agent/types/executing.rs` | Reviewing counts as executing |
| `src/agent/types/delegation.rs`, `event.rs` | `auto_approval` field, fold and `Same` |
| `src/agent/subagents.rs`, `child_run.rs` | passes the `AutoApproval` handle to children |
| `src/daemon/host.rs`, `src/agent/live_session.rs` | initializes `auto_approval` on new root Sessions and `/clear` from live `SavedDefaults` |
| `src/config.rs`, `src/config/settings.rs`, `edit.rs` | `decision_model`, `auto_approval` keys, `SavedDefaults`, settings and saving/clearing |
| `src/agent/agent_loop/active_choice.rs` | handles new `Setting` variants in `apply_setting` |
| `src/agent/protocol.rs`, `src/command/registry.rs`, `src/agent/command/submission.rs`, `src/ui/realm/submit.rs`, `src/ui/store/agent.rs`, `replies.rs`, `steps.rs` | `SetAutoApproval`, `/auto`, refusal notice |
| `src/ui/views/mode_line.rs`, `footer.rs`, `src/ui/realm/components/mode_line.rs`, `permission_prompt.rs`, `config_prompt.rs`, `src/ui/store/agent/prompt_queue.rs`, `src/ui/views/projection/block.rs`, `item.rs` | Mode Line badge, reviewing badge, escalation reason, Config Panel fields |

### Decision records

- New ADR-0016 "Auto approval by a Decision Model". It amends ADR-0004 (a model's ruling is
  recorded and shown) and ADR-0005 (guarded calls may be approved by the Decision Model rather
  than always by the user), and restates that Auto Approval is not a security boundary.

## API Design

### Config (`miso.toml`, top level)

```toml
decision_model = "openrouter/<vendor>/clef"   # any ModelId; unset = Auto Approval unavailable
auto_approval = true                           # default for new Sessions
```

- `decision_model` parses as `Option<ModelId>` with the same rules as `model` (arbitrary
  `<provider>/<model>` accepted).
- `auto_approval` parses as `bool`, default `false`. With no `decision_model`, new Sessions start off and show the error
  "auto_approval disabled: set decision_model".
- Both are `SettingKey` / `Setting` variants (and fields on `SavedDefaults`) so `/config` can save
  them (`applies_on_restart` is `false` for both). Saving `Setting::DecisionModel(None)` removes
  `decision_model` from `miso.toml`.

### Decision Model call

- `CallSettings { model: decision_model, reasoning_effort: None }`.
- System context is a fixed rubric: approve routine work that fits the user's request; deny
  destructive, irreversible or off-task actions; escalate when unsure. Reply with JSON only.
- One user message with labelled sections: `Command`, `Interpreter`, `Workspace Root`,
  `User request`, `Recent assistant text`.
- No tools are offered.
- Reply contract (strict JSON object, `#[serde(deny_unknown_fields)]`, no markdown code fences or
  trailing text; anything else escalates as `"unreadable ruling"`):

  ```json
  {"ruling": "approve" | "deny" | "escalate", "reason": "<= 500 chars"}
  ```

  `reason` is optional on `"approve"` (ignored if present); on `"deny"` and `"escalate"`, a missing
  or whitespace-only `reason` becomes `"no reason given"`, and values over 500 `chars` are
  truncated to 500 `chars`.

- Timeout: 30 s from when the provider resolves, a constant.

### Protocol (Client → Agent)

- New `Action::SetAutoApproval(bool)`. Accepted on a root Session; a Delegated Session refuses it.
- New `Rejection::AutoApprovalUnavailable(reason)` when no `decision_model` is set or its
  provider has no credentials. Refusal records only the `Rejection` on the request reply (it does
  not publish `LiveChange::Error`), leaving the Session unchanged and nothing published.
- No action for rulings; they are internal to the Agent.
- `ToolApproval` on a Reviewing call is accepted like any decision on a waiting call.

### What the model reads

- Model denial: `denied by decision model: <reason>`.
- Model approval: the call's output, with no note.

## Data Model

- `SessionKind::Root` gains `auto_approval: bool`, `#[serde(default)]`, set through a new
  `SessionField::AutoApproval(bool)`.
- `AwaitingApproval` serializes as the flattened `ToolGate` plus `review: GateReview`,
  `#[serde(default)]` (`Manual`), skipped when `Manual`. `ReviewReason` is a bounded string
  parsed on load.
- Review transitions reuse `ItemUpserted`.
- `Approver::Model` is a new serde variant.
- No Session Log format version bump. Old logs load unchanged (`#[serde(default)]`); an older build
  reading a log that holds `Approver::Model` or the new field fails to load it, which is accepted
  pre-v1.
- Daemon Protocol (`src/protocol.rs`): per P5 decision T33, because this feature adds new
  data-carrying variants inside Session and Protocol types (`Approver::Model`,
  `SessionField::AutoApproval`, `GateReview`, `Action::SetAutoApproval`,
  `Rejection::AutoApprovalUnavailable`, new `SettingKey`/`Setting` variants), the release that
  ships it raises `MIN_SUPPORTED` (during pre-v1 `0.1.0` development, `/restart` picks up rebuilt
  daemons).

## Trade-offs

- **Review in the Agent loop** was chosen over reviewing inside `ShellTool` and over a headless
  protocol Client. The tool has no user intent or provider, and a denial there has no gate to
  settle against. The Client works only on the daemon build, still needs the review state, and
  adds a process. The loop reuses `decide_with`, first decision wins and recovery, and works in
  both builds.
- **The Decision Model can deny on its own** (user's choice). False denials cost a turn; the main
  model reads the reason and can adapt or ask the user.
- **Workspace Guard calls go to the model** (user's choice). This weakens ADR-0005's guarantee
  that out-of-workspace paths always reach a human; ADR-0016 records it.
- **Context excludes tool outputs.** That limits prompt injection from files and command output
  at the cost of less context. Injection through the user's request or assistant text remains
  possible, so this is still not a security boundary.
- **Reviews start only when the response is complete**, so the model judges the whole response
  and no decision lands mid-stream; a follower may see the call as waiting for one publish
  before it shows as reviewing.
- **Reviewing counts as executing**, so unattended daemon work survives a review; an escalated
  call still lets a detached root close.
- **The prompt is hidden while reviewing.** Fewer interruptions, at the cost of up to 30 s
  before an escalated call reaches the user.
- **Cost and latency:** one extra provider call per call that would have prompted. Permission
  Rules still short-circuit first.

### Known limitations

- Only Shell Calls are reviewed, because only they gate today.
- The Decision Model never adds Session Rules.
- The rubric, timeout and reasoning effort are fixed.
- In a Subagent Run the Decision Model sees the assignment, not the user's original request.
- In a single TUI, while a Permission Prompt is on screen, focus belongs to the prompt and the
  Composer is hidden (`composer_free` is false), so turning Auto Approval on while `Manual` calls
  are already waiting is reachable via another Client or protocol request, not from that TUI's
  Composer.

## Open Questions

None.
