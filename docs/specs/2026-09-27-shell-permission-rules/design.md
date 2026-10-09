# Shell Permission Rules

Status: approved (2026-09-27), revised 2026-09-29 for the type-driven refactor (c7e3216, #27) and the dead-code cleanup that followed it (61c9ee8, #28) — ready for `spec-plan`. Line anchors are verified against `origin/main` at 61c9ee8; they match this branch once main is merged in.

## Problem

Every Shell Call requires an explicit approval prompt today (ADR-0001). That is correct — Miso
has no sandbox and approval is the only authority boundary — but it makes routine, harmless
commands (`ls`, `git status`, `cat some/file`) as expensive to run as genuinely consequential
ones. The user wants routine commands to skip the prompt while everything else keeps prompting
exactly as it does now.

Who has this problem: any Miso user running an agent that issues shell commands, every single
turn, for the lifetime of a session.

How they solve it today: click Approve repeatedly, once per Shell Call, forever.

## Framing (do not drift from this)

Permission Rules cut down on prompts. They are **not** a security boundary and were never
meant to be one — if the agent wants to run something harmful, it still can once a human has
approved anything at all, because Miso has no sandbox and isn't getting one. Explicitly out of
scope, rejected during discovery as unnecessary hardening/scope creep:

- Argument-path checks ("is this path outside the workspace"). *Reversed by ADR-0005 after the
  code review: see "Review response".*
- Per-program flag denylists or special-casing (no `sed -i`, `find -exec`, `rg --pre`, etc.).
- Deny rules, rule precedence, or anything that lets one source override another.
- A scroll-to-unlock gate on long commands before Approve is clickable.

ADR-0004 states this framing as the durable decision record; this design implements it.
(ADR-0003 is the separate type-driven-simplification ADR that landed with the refactor; this
design follows it — see "Type-driven shape" below.)

## Scope

**In scope:**

- A `PermissionRule` domain type (a shell glob, parsed once at the boundary) and three rule
  sources — Default, Config, Session — combined by union with no precedence.
- A dependency-free allow-list lexer (`shell_segments`) that splits a canonical command into
  pipeline/`;`/`&&`/`||` segments and fails closed (prompts) on anything it does not recognize as
  a word-only command sequence.
- Per-segment matching: every segment of a command must match some effective Permission Rule
  for the whole call to skip approval; one unmatched segment means the whole call still prompts.
- Making `ShellTool` skip `gate.approval` when every segment matches, reusing the scheduler's
  existing no-approval `Stage::Ready` path — no scheduler changes.
- A "don't ask again" choice on the existing approval panel that adds proposed rules to the
  **root** Session's shell rules through its rule transitions (from a root call or a Subagent
  Run's call) and auto-approves every waiting call, in any session the root owns, that the new
  rules cover.
- `[permissions] shell = [...]` in `~/.config/miso/miso.toml`, read once at startup, never
  written by Miso.
- A `/permissions` slash command that lists the effective rule set grouped by source, letting
  Session rules be added and removed (Config and Default stay read-only in that view).
- Long-command clipping in the approval panel with a "view all" affordance, matching the
  existing shell-tool spec's scrollable-command requirement; Approve stays clickable regardless
  of length.

**Out of scope:** everything in the Framing section above, plus:

- Any change to what happens to a call once it *is* approved (execution, concurrency, output
  capture — all covered by the existing shell-tool spec/ADR-0001, untouched here).
- Visual redesign of the approval panel itself (separate, already-in-flight work).
- Marking, in the UI or the durable record, whether a call was permitted-by-rule versus
  explicitly clicked — both render identically. Not an oversight: this isn't a security
  boundary, so an audit trail buys nothing here and costs a new UI state plus a new durable
  field for no story that needs it.
- Per-agent-definition shell rules (D5). Agents share the root's rules; there is no
  "this subagent may run X" configuration.
- Any config file the user hasn't created; Miso does not write `[permissions]` into the
  first-run config scaffold (see Open Questions).

## Decisions from the subagent merge (D1–D5)

These were recorded during `spec-plan` after subagents landed and are now part of the design:

- **D1 — Child "don't ask again" saves to the root Session, as two commands.** A delegated
  Session never carries rules. "Approve, don't ask again" sends two commands: an unscoped
  `AddSessionShellRules(rules)` (always handled by the root loop) and then the ordinary
  owner-scoped `ToolApproval`. `ToolApproval` gains no field, and `route_command` is unchanged
  — it cannot reach the root Session (`root_subagents.rs:197-202`) and only learns whether the
  root owns a child after forwarding. Because the add command is unscoped, a child's rules land
  on the root Session. No new `AgentEvent`/`ChildEvent`.
- **D2 — Children see root rules live.** `ToolRegistry::for_child` shares the same `ShellTool`
  `Arc` (`src/tool/catalog.rs:77-91`), so a child consults the same live rule handle. This is a
  documented exception to the launch-time settings snapshot ("Subagent Runs inherit a launch-time
  settings snapshot", `src/agent/CONTEXT.md:181`; tool-subagent `design.md:189-192`): rules are
  approval policy, not call settings, and a rule the user just added or removed should apply to
  the next call regardless of which agent makes it. It is conditional: `for_child` filters by
  eligibility (shell is `NonPlanModes`, `tools/shell.rs:47`), scope, and the definition's
  `tools:` allowlist, so a child whose definition leaves out `shell`, or a plan-mode parent,
  launches a child with no shell tool and the rules never apply to it.
- **D3 — A rule change re-checks waiting approvals in every session.** Replaces the earlier
  "re-scan the same batch" design. Each loop, on a rule change, re-checks its own
  `AwaitingApproval` shell calls and approves the now-matching ones. Execution stays an explicit
  user step (`ExecuteApprovedTools`). Approving a call that is already `Approved` is a no-op
  (see the D1/D3 race below).
- **D4 — `/permissions` can remove Session rules**, and the change takes effect immediately for
  running children (via D2).
- **D5 — No per-definition shell rules** (see Out of scope).

## User Stories

**US-1 (must):** As a user, I want routine read-only commands (`ls`, `git status`, `cat`, …) to
run without a prompt, so that I only get interrupted for calls that actually need a decision.
- Given the agent issues `git status`, when every segment of the canonicalized command matches
  a Default Permissions rule, then the call executes with no approval prompt and no `AwaitingApproval`
  state — it goes straight through the scheduler's existing `Stage::Ready` path.

**US-2 (must):** As a user, I want to always-allow my project's build/test commands, so that I
don't have to approve `cargo test` every session.
- Given `~/.config/miso/miso.toml` contains `[permissions]\nshell = ["cargo test *"]`, when the
  agent runs `cargo test --lib`, then the call skips approval; when it runs `cargo publish`,
  then it still prompts (no partial-token matching past `*`'s own segment).

**US-3 (must):** As a user reviewing an approval prompt, I want to approve once and not be
asked again for that shape of command this session, so that repeated variations of a call I've
already vetted stop interrupting me.
- Given a call awaiting approval whose command parsed cleanly into segments, when I choose
  "Approve, don't ask again for `<rules>`", then those rules are appended to the root
  Session's `permissions.shell` and the call proceeds; a later call in the same session — from
  the root or any of its agents — matching those rules skips approval.
- Given a call whose command the parser structurally rejected (has_error, disallowed node,
  substitution, redirect outside the allowed three forms, …), when I view the approval prompt,
  then "don't ask again" is not offered — only plain Approve/Deny, because there is no clean
  per-segment glob to propose.

**US-4 (should):** As a user deciding one call among several waiting approvals — in one batch or
across the root and its agents — I want my "don't ask again" choice to also clear the other
waiting calls it now covers, so that I don't re-approve the same shape of command twice.
- Given two `AwaitingApproval` calls both shaped like `git log --oneline -n *` (same batch, or
  one in a child's batch), when I approve the first with "don't ask again", then the second
  call's chip flips to Approved automatically without a separate click. It still needs the
  normal Execute confirmation to run.

**US-5 (should):** As a user, I want to see and manage what's currently letting commands skip
approval, so that the behavior isn't a black box.
- Given I run `/permissions`, when the panel opens, then I see every effective Permission Rule
  grouped by source (Session, Config with its file path, Default); I can add or remove a
  Session rule; Config and Default rules are read-only there. The panel always shows the root
  Session's rules, even while a child's approval is on screen.

**US-6 (must — the safety-relevant story):** As a user, I want any command that doesn't parse
cleanly, or where even one segment of a multi-segment command doesn't match a rule, to still
prompt exactly as it does today, so that Permission Rules never silently widen what runs
unattended.
- Given `git status; rm -rf /tmp/x`, when `git status` matches Default but `rm -rf /tmp/x`
  matches nothing, then the whole call prompts — Permission Rules never partially trust a call.

## Constraints

- Unix-only, same as the rest of the shell tool (ADR-0001); no change here.
- Commands are already capped at `shell_command_bytes` (default 4096) before this feature sees
  them; rule matching operates on that same canonicalized, length-bounded string
  (`ShellInput.command`).
- No sandbox exists and none is being added — restated from Framing because it drives every
  matching-scope decision below.
- No new dependencies. Nothing in the current dependency tree provides shell parsing (confirmed:
  no existing `shell_segments`-shaped module in `src/`), so `shell_segments` is a small
  hand-written lexer. tree-sitter was tried first and removed because it compiles C through `cc`;
  `brush-parser` was spiked and rejected (see Open Questions, item 1).
- Union-only permission composition: nothing added here may deny or override a rule from
  another source. There is no rule-precedence concept to design.
- The persisted session shape stays `miso-session-v2`: `permissions` is an additive field that
  is omitted when empty, so every existing v2 file and golden fixture still loads and
  round-trips.

## Context

### What exists today (post-refactor anchors)

The Shell Tool (`src/agent/tools/shell.rs`) is one `Tool` implementation. `ShellTool { definition,
workspace_root, shell, limits }` (`:27-32`) has two constructors, `new` (`:36`, `#[cfg(test)]`
since #28, as is `shell_tools()` in `tools/mod.rs`) and `with_limits` (`:40`). It is registered once, in `runtime_tools` (`src/agent/loop_task.rs:149-191`,
`ShellTool::with_limits` at `:170-177`) into an `Arc<ToolRegistry>` for the whole process, and
child registries share that same tool instance through `ToolRegistry::for_child`
(`src/tool/catalog.rs:77-91`). The registry survives `NewSession`. Any state `ShellTool` needs
that varies per-Session (the Session-sourced rules) therefore cannot be a field baked in at
construction; it has to be a handle the Agent can update after the fact while `ShellTool` keeps
reading it — and because children share the tool, a child automatically reads it too (D2).

`ShellTool::execute` (`tools/shell.rs:63-102`) parses the input with
`parse_shell_input_with_limits` (`src/agent/shell.rs:137`, returns `ShellInput { command,
timeout_ms }`, error type `ShellParseError`), then unconditionally builds a `GateRequest` with
`gate.approval = Some(ToolApproval { title, details })` (`:72-80`) and calls
`context.permission(gate).await?` (`:81`). `GateRequest::new` (`src/tool/context.rs:81-89`)
defaults `approval` to `None`; `ToolContext::permission` (`:169-189`) is one-shot and forwards
the request to the scheduler, blocking until a decision arrives.

The scheduler already branches on whether `approval` is populated. In `receive_signal`'s
`Signal::Gate` arm (`src/tool/scheduler.rs:502-528`) a gate with `approval.is_some()` becomes
`Stage::AwaitingApproval`; otherwise `Stage::Ready` and it joins the ready queue immediately
(`:521-527`). This is the exact path a permitted call should take — no scheduler change is
needed, only that `ShellTool` sometimes leaves `gate.approval` as `None`.

The domain side already models both outcomes. `ToolItemLifecycle::prepared`
(`src/agent/types/tool_item.rs:338-355`) turns a gate with an approval into
`AwaitingApproval(ToolGate)` and one without into `Pending(Prepared(args))`; `started()`
(`:364-379`) takes `Pending(Prepared)` to `Running` the same way `todo` already does. No
lifecycle change. The approval prompt travels inside `ToolGate` and survives `Running` and
`Settled` (`approval()` at `:294`), which is why `propose_rules` can live in
`ToolApproval.details` and still be there for a recovered call.

`Session` (`src/agent/types/mod.rs:83-95`) is no longer plain-serde. It derives `Serialize` but
**not** `Deserialize`; all fields are private behind accessors and transitions. Loading goes
`RawSession` (`:41-56`, `#[derive(Deserialize)]`, no `deny_unknown_fields`) →
`TryFrom<RawSession> for Session` (`:58-81`) → private `validate()` (`:1448-1569`), which
returns `SessionValidationError` (`:1586-1608`). Each `Session` transition refuses the states
`validate()` forbids, and `debug_assert_valid` (`:1415`, called from `SessionStore::write`,
`src/session_store.rs:153`) is the tripwire. Adding a session field touches four places:
`Session`, `RawSession`, the `TryFrom` destructure, and `Default for Session` (`:198-210`), plus
the struct literal in the `session_serde_omits_runtime_settings` test
(`src/agent/types/tests.rs:241`). `SessionKind { Root, Delegated(Box<DelegationMetadata>) }`
(`src/agent/types/delegation.rs:41-46`) distinguishes a child; a child is born delegated
(`Session::delegated`, `mod.rs:257`) with empty todos and nothing inherited.

`todos` is the field-addition precedent, and the pattern for "a tool's effect touches Session
state" is still: the tool stays dumb and the Agent applies the effect. `TodoTool::execute`
(`src/agent/tools/todo.rs:45-66`) is stateless; the Agent applies the result in the
`SchedulerEvent::Finished` arm (`src/agent/loop_task/scheduler_reducer.rs:130-175`) by cloning
the session, calling the `replace_todos` transition (`types/mod.rs:476-483`, which validates and
returns `SessionValidationError`), persisting the clone, and only then swapping it in. Shell
Permission Rules cannot follow this pattern for the *decision*, because it has to happen inside
`ShellTool::execute`, before the Execution Gate is sent. So `ShellTool` needs read access to the effective
rule set at call time; only the *appending/removing* of Session rules follows the todo pattern
of "the Agent writes to Session state after the fact" — clone, mutate through a transition,
persist, swap. The todo path persists with `persist_completed_outcome`
(`scheduler_reducer.rs:169`, which retries I/O errors); rule writes instead use `persist_required`
(`loop_task.rs:3001`) the way the `ToolApproval` arm does.

`Command::ToolApproval { tool_item_id, approved }` (`src/agent/protocol.rs:113-117`) is handled
only in `process_idle_command` (`loop_task.rs:1897-1940`): clone session and runtime, approve or
settle-as-denied, `persist_required` (`:3001-3012`), commit, then send a snapshot and the
recomputed batch. It is rejected while streaming or waiting for a stream start
(`:1701-1716`, `:2113-2129`). `ToolCallAssembly::approval_batch` (`loop_task.rs:2751-2789`)
assembles the `ApprovalBatch` DTO and includes only calls whose `approval()` is `Some`, which a
permitted call never has. `Command::ExecuteApprovedTools` (`:1941-1974`) is the explicit step
that releases approved calls to the scheduler.

Session replacement is now simple. `Command::SwitchSession` and `SessionRuntime::activate_switch`
were removed by the refactor; the only replacement command is `Command::NewSession`, handled at
three sites — `wait_for_stream_start` (`loop_task.rs:1764`), `process_idle_command` (`:2014`),
`process_stream_command` (`:2175`) — each calling `SessionRuntime::begin_new_session`
(`src/agent/session_runtime.rs:103-106`) and assigning `*session`. Each is preceded by
`drain_children` (`loop_task/root_subagents.rs:174-195`), so no child is alive across the swap.
A resumed session enters as `initial_session` at startup, before `run_agent_loop` (`:672`)
begins. The live rule handle must therefore be synced once at loop start and at those three
`NewSession` sites, and nowhere else.

Production wiring is `MisoApp::new` → `MisoAgent::new`/`spawn` (`src/app.rs:185-264`) →
`runtime_tools` (`loop_task.rs:149-191`) → `agent_task_with_subagents_and_questions`
(`:266-331`, which builds the `CoordinatorConfig` factory at `:289-301` and calls
`run_agent_loop` at `:312-328`). `MisoAgent` stores `tool_limits`, not the whole `Config`
(`app.rs:162-178`), so the permission rules need their own field alongside it. The legacy
`agent_task_with_skills` (`:116`) and the other `agent_task_with_*` entry points are used by
tests; they keep prompting for everything.

Child routing: the root forwards `SessionCommand { session_id, command }` through
`route_command` (`root_subagents.rs:197-244`; `root_scoped_command` at `:151-162` unwraps only
`Cancel`/`ToolApproval`/`ExecuteApprovedTools` for the root's own id). A child accepts only
`Cancel`, `Shutdown`, `ToolApproval`, `ExecuteApprovedTools`, `ToolResponse`
(`child_command_allowed`, `loop_task.rs:1314-1324`), and `SubagentCoordinator::command`
(`subagents.rs:153-168`) further limits the root→child path to approval commands. The two new rule commands are unscoped
(a `SessionCommand{root, …}` wrapper would be silently dropped by `root_scoped_command`), and both
child filters must reject them.

The model-facing tool description ("Execute a non-interactive command with {shell} -c from the
Workspace Root. Every command requires user approval.") is in
`shell_tool_definition_with_limits` (`src/agent/shell.rs:230-247`); the sentence is on `:235`
and becomes false once approval is conditional.

Config (`src/config.rs`) is a flat `Config` (`:175-196`) deserialized after a raw `toml::Table` pre-pass
(`reject_removed_keys`, the legacy-provider migration) with no `deny_unknown_fields`, with a nested `ToolsConfig { limits: ToolLimits }` (`:151-155`) and
`AgentsConfig` (`:157-167`) — the precedent for a sibling `permissions: PermissionsConfig`
field with `#[serde(default)]`. Types are parsed at load: `ProviderKind` has a custom
`Deserialize` and `ToolLimits` are `NonZeroUsize`, so a bad value fails inside `toml::from_str`
with a line/column span (`ConfigError::ParseError`, `load_from` `:253-281`; the span-snippet
behavior is pinned by `operational_limits_reject_zero_with_setting_name`,
`src/config/tests.rs:42`). The file is `miso.toml` (`config_path_from`, `:560-566`), **not**
`config.toml`. `default_config_toml` (`:515-552`) fully populates `[tools.limits]` on first run;
seeding a `[permissions]` section is an open question (see Open Questions).

The slash-command pattern (`src/ui/realm/slash/registry.rs`, `dispatch.rs`, `picker.rs`):
`BUILTIN_COMMANDS: [SlashCommand; 7]` (`registry.rs:3-53`: help, clear, quit, model, theme,
mode, agents), a `SlashCommandId` enum (`:55-64`), an exhaustive `dispatch()` (`dispatch.rs:11-25`)
returning `SlashOutcome { OpenPicker(PickerKind), NewSession, Quit }` (`:5-9`), applied by
`Model::apply_slash_outcome` (`ui/realm/model.rs:2041-2053`). `registry_contains_all_v1_builtins`
(`registry.rs:221-230`) asserts the exact name list. `PickerState` is a single-select,
type-to-filter list that closes on selection. `/permissions` needs richer interaction, so it is
a dedicated panel. Precedents for a non-Picker panel: `QuestionPanel`
(`components/question.rs:26`, mounted on demand at `model.rs:1180`, unmounted at `:1152`, with
`QuestionState` transitions in `question_state.rs`) and `TodoView` (`components/todos.rs:11`,
rendered as a raw `Paragraph` by `Model`, not a component).

The approval UI was split by the refactor. `ApprovalQueue` (`src/ui/realm/approval_queue.rs:104`)
holds `active: Option<Reviewing>`, `waiting` and `return_focus`, and builds the owner-scoped
commands: `scope()` (`:251-261`) wraps a `Root` or `Child` owner's command in
`Command::SessionCommand`, `command_for(index, decision)` (`:266`) builds a scoped
`Command::ToolApproval`, and `confirm_command()` (`:285`) builds `ExecuteApprovedTools`. The
rendering component is `ApprovalSurface` (`components/approval.rs:18-25`), which holds
`selected`, `scroll`, `warning_consumed`; keys are handled in `on()` (`:212-245`)
(`a`/`d` send `UiMsg::ApprovalDecide(index, bool)`, Enter sends `ApprovalConfirm`), and command
text is rendered unclipped in `lines()` (`:94-103`) with only whole-panel PageUp/PageDown scroll
(`:228-235`). `model.rs` routes `ApprovalDecide` via `decide_approval` (`:1478`) →
`approval.command_for` → `send_agent_command_or_error`. The UI keeps the root `Session` in
`latest_session` (`model.rs:223`, set by `apply_session_snapshot` `:665-724`); a child's session
is in `ChildView.session` (`ui/realm/agents.rs:85`). There is no `approval_command` function any
more.

### Research table

| Concern | Existing code | Decision | Current requirement |
|---|---|---|---|
| Canonical command | `parse_shell_input_with_limits`, `src/agent/shell.rs:137` → `ShellInput` | reuse | Match rules against the exact bytes already canonicalized and length-capped for approval/execution (US-1–US-6) |
| Approval-gate construction | `ShellTool::execute`, `src/agent/tools/shell.rs:63-102` | modify | Skip `gate.approval` when every segment matches (US-1, US-2); keep building it, with proposed rules attached, when not (US-3, US-6) |
| No-approval execution path | `Signal::Gate` arm `src/tool/scheduler.rs:502-528`; `ToolItemLifecycle::prepared`/`started`, `src/agent/types/tool_item.rs:338-379` | reuse | A permitted call must execute like today's non-approval tools (`todo`), including running mid-stream (see Known limitations), with no new scheduler stage or lifecycle state (US-1) |
| Per-call approval decision | `Command::ToolApproval` handling, `loop_task.rs:1897-1940` | modify | Make approving an already-`Approved` call a no-op (D1/D3 race); no new field (US-3) |
| Waiting-approval re-check | `ToolCallAssembly::approval_batch`, `loop_task.rs:2751-2789` | modify | On a rule change, each loop approves its own now-matching `AwaitingApproval` shell calls, across all sessions (US-4, D3) |
| Session persistence | `Session`/`RawSession`/`TryFrom`/`validate`, `src/agent/types/mod.rs` | modify | Add `permissions: SessionPermissions`, `#[serde(default)]` on the raw side, omitted when empty; root-only enforced in `validate()` and by the transitions (US-3) |
| Session-effect-after-tool pattern | `replace_todos` + clone→persist→swap, `types/mod.rs:476`, `scheduler_reducer.rs:130-175` | reuse | Rule changes follow the same clone → transition → `persist_required` → swap shape (US-3, US-5) |
| Session replacement | three `NewSession` sites, `loop_task.rs:1764,2014,2175` | modify (call sites) | Resync the live handle right after each `*session = …` and once at loop start (US-1, US-3) |
| Child approval routing | `route_command`/`root_scoped_command`, `root_subagents.rs:151-244` | reuse (unchanged) | The UI sends an unscoped `AddSessionShellRules` plus the normal scoped `ToolApproval`; no routing change (D1) |
| Config plumbing | `Config`→`ToolsConfig` (`src/config.rs:151-196`) → `MisoAgent` (`src/app.rs:162-264`) → `runtime_tools` (`loop_task.rs:149-191`) | modify | Add `permissions: PermissionsConfig`, read once, threaded as its own `MisoAgent` field (US-2) |
| Shell parsing | none in the repo today | new | Allow-list lexing of word-only command sequences into segments (US-1, US-2, US-3, US-6) |
| Slash command registration | `BUILTIN_COMMANDS`, `SlashOutcome`, `dispatch` (`src/ui/realm/slash/*`) | modify | 8th builtin `/permissions` opening a rule-management panel; not a `Picker` (US-5) |
| Approval panel | `ApprovalQueue`/`ApprovalSurface` (`approval_queue.rs`, `components/approval.rs`) | modify | Third action, owner-scoped via existing `scope()`; command clipping in `lines()` (US-3, US-4) |
| Model-facing tool description | `src/agent/shell.rs:235` | modify | Must not claim universal approval once it's conditional (US-1) |
| Mixed-batch test precedent | `generic_approval_batch_waits_for_all_gates_without_blocking_ready_work`, `tests/agent_loop/approvals.rs:188` | reuse (as a pattern) | Regression coverage for a batch mixing permitted and prompted calls (US-1, US-4, US-6) |

## Type-driven shape

Per ADR-0003 (type-driven simplification), a rule string is parsed once at the boundary it enters
and every downstream site holds a valid type.

- **`PermissionRule`** is a newtype (literal words plus an optional trailing-`*` flag). It is
  built only through `TryFrom<String>`, which rejects blank rules, rules over
  `MAX_PERMISSION_RULE_BYTES`, and a `*` anywhere but as a final standalone word. It is
  `Serialize`/`Deserialize` through `#[serde(try_from = "String", into = "String")]`, so config
  load and session load both parse at the boundary and there is no `validate_rules(&[String])`
  free function to forget to call.
- **`ShellRules`** wraps a bounded, de-duplicated `Vec<PermissionRule>`
  (`MAX_SESSION_PERMISSION_RULES`), with `TryFrom<Vec<PermissionRule>>` enforcing the bound and
  de-duplication. An over-bound set is rejected on load, never truncated.
- This narrows an earlier position ("no syntax validation on rules"): structural nonsense is now
  a load-time error with a typed message; whether a well-formed rule can ever match anything
  real is still the user's business, with no security consequence.
- **Root-only rules are enforced by the type of the rule set's transitions, not a comment.**
  `Session` keeps a flat `permissions: SessionPermissions { shell: ShellRules }`, but its
  mutating transitions (`replace_shell_rules`, `add_shell_rules`, `remove_shell_rule`)
  return an error on a `Delegated` session, and `validate()` gains
  `SessionValidationError::DelegatedSessionHasShellRules`, so a hand-edited child file with rules
  is refused at load. (Encoding the rules inside `SessionKind::Root` was considered and rejected:
  it would change how `kind` serializes and touch every `SessionKind::Root` match for a
  guarantee the transition guard already gives.)
- **`ParseOutcome` (parse, don't validate for commands).** `shell_segments::parse` returns
  `Segments(Vec<Segment>)` or `Rejected`; `permits`/`propose_rules` accept `&[Segment]`, so a
  rejected command cannot reach the matcher.
- **`propose_rules` across the approval boundary.** The proposal is stored as JSON in
  `ToolApproval.details` because it persists with the `ToolGate`. `ApprovalQueue` parses it once,
  on receipt, into `Vec<PermissionRule>`; a missing or unparsable value means "no offer", so the
  panel never re-checks strings.

## Architecture

### New modules

**`src/agent/shell_segments.rs`** — an allow-list lexer, not a shell parser: it recognizes a small
safe subset and returns `Rejected` on any character or construct outside it. Exposes:

```rust
pub struct Segment { pub words: Vec<String> }

pub enum ParseOutcome {
    Segments(Vec<Segment>),  // a word-only command sequence, one Segment per command
    Rejected,                 // anything outside the subset, or no command at all
}

pub fn parse(canonical_command: &str) -> ParseOutcome;
```

The accepted subset, in one pass over the characters:

- **Words:** unquoted characters are alphanumerics and `_ . / , : @ % + -`; `=` is allowed only
  after the program word and never at the start of a word (so `--features=a,b x=1` works while
  zsh's `=cmd` and an assignment prefix `FOO=1 ls` are rejected). `'…'` is literal (no newline).
  `"…"` may not contain `$`, a backtick, `\`, `!` or a newline. Adjacent quoted and unquoted parts
  join into one word (`-g"*.py"` is `-g*.py`). An empty word (`''`) is rejected.
- **Separators:** `|`, `||`, `&&`, `;`. Empty segments (`ls ||| x`, `&& ls`, a trailing operator,
  empty or whitespace-only input) are rejected, as are a single `&` and a newline.
- **Reserved words** (`if then else elif fi for while until do done case esac in function select
  time coproc`) are rejected as the program word, since they start compound syntax. They remain
  ordinary arguments (`echo if then done`).
- **Redirects:** exactly `2>&1`, `>/dev/null` and `2>/dev/null` (optional space after `>`), at the
  start of a word and ending at whitespace, an operator or end of input, in any position and
  any count. A redirect contributes no words, and words after it stay in the segment
  (`ls 2>&1 -la` is `["ls", "-la"]`). Every other redirect (`>file`, `1>`, `&>`, `>>x`, `<in`,
  `2>&-`, `>&2`, `3>&1`) and any glued form (`ls2>&1`, `"x">/dev/null`) is `Rejected`.
- Everything else is `Rejected`: `$`, backticks, `\`, `* ? [ ] { } ~ ^ # !`, parentheses and
  braces, `<`, a stray `>` or `&`, comments, heredocs and background jobs.

A segment boundary is `|`, `;`, `&&`, `||`; `*` in a rule never crosses one, which holds
structurally because rules are matched per-`Segment` and a `Segment` cannot contain a separator.

**`src/agent/shell_permissions.rs`** — the matching/proposal engine, which never sees
shell syntax. Exposes `PermissionRule` and `ShellRules` (see Type-driven shape) and:

```rust
/// Read handle: cloned into ShellTool and into every loop (root and children).
#[derive(Clone)]
pub struct ShellPermissions {
    default_rules: Arc<[PermissionRule]>,       // built-in, fixed at construction
    config_rules: Arc<ShellRules>,              // from Config, fixed at construction
    session_rules: Arc<RwLock<ShellRules>>,     // mutable; written only via SessionRuleWriter
    changes: watch::Receiver<u64>,              // bumped on every write
}

impl ShellPermissions {
    pub fn new(config: ShellRules, session: ShellRules) -> (Self, SessionRuleWriter);
    pub fn prompt_always() -> Self;                                      // no rules at all: tests, legacy entry points
    pub fn permits(&self, segments: &[Segment]) -> bool;                 // every segment matches
    pub fn propose_rules(&self, segments: &[Segment]) -> Vec<PermissionRule>;
    pub fn effective(&self) -> EffectiveRules;                           // per-source views for /permissions
    pub fn subscribe(&self) -> watch::Receiver<u64>;
}

/// Write handle: root loop only. Children receive `None`.
pub struct SessionRuleWriter { /* … */ }
impl SessionRuleWriter {
    pub fn replace(&self, rules: ShellRules);           // loop start, NewSession
    pub fn append(&self, rules: &[PermissionRule]);     // remember; dedupes
    pub fn remove(&self, rule: &PermissionRule);        // /permissions; exact match
}
```

The read/write split makes "only the root writes" a type fact rather than a convention: a child
loop is handed a `ShellPermissions` and no `SessionRuleWriter`. No lock is held across an
`.await`; a poisoned lock recovers its inner value. `Session.permissions.shell` remains the
durable source of truth; the `Arc<RwLock<…>>` is a live mirror the root keeps in sync, the same
relationship the in-memory `session` has with the on-disk `SessionRecord`.

A `PermissionRule` is a whitespace-tokenized sequence of literal words with an optional final
standalone `*` meaning "any number of trailing words, including zero." Rules are hand-written
Defaults or short user-authored strings like `"cargo test *"`, so a plain whitespace split is
enough; using the segment lexer for trusted rule strings would be over-engineering.
`permits` requires every `Segment` to match at least one rule in the union of all three sources.
**`ParseOutcome::Rejected` always means "prompt, propose nothing"** — a structural parse failure
never reaches `permits`/`propose_rules`.

`propose_rules` derives one glob per segment that failed to match any rule, de-duplicated:
`<program> *` by default; `<program> <subcommand> *` for the subcommand-shaped tools
(`git`, `cargo`, `npm`, `go`, `docker`), e.g. `cargo publish --dry-run` proposes
`cargo publish *`; and the exact segment (no widening) when the second word starts with `-`.
When the command was `Rejected` there are no segments to propose from, so the option is omitted
(US-3's second scenario).

Default Permissions are a fixed list built at construction — no config, no I/O:

```
ls *, pwd, cat *, head *, tail *, wc *, grep *, which *, echo *, git status *, git branch
```

(Revised after the code review, see "Review response": `rg`, `fd`, `tree` and `git diff/log/show`
were removed because they take switches that run programs or write files.)

(Deliberately: bare `pwd` and bare `git branch`, with no trailing `*`, only match the exact
argument-less invocation — `git branch -a` still prompts, keeping Default Permissions narrow;
anything broader goes in Config. `git status *` matches bare `git status` because the trailing
`*` matches zero words.)

### Why a shared handle, not a per-call value

`ShellTool` lives in an `Arc<ToolRegistry>` built once by `runtime_tools` and never reconstructed
across `NewSession`; children share it. Default and Config rules are static for the process's
life (Config is read once), so they are plain fixed fields. Session rules are not static — they
grow via "don't ask again", shrink via `/permissions`, and are replaced wholesale on
`NewSession` — so they sit behind interior mutability that both `ShellTool::execute` (read
side, synchronous check before the gate) and the root loop (write side) can reach without
threading a `&mut Session` into the tool. A `std::sync::RwLock` is enough: reads are quick and
uncontended, never held across an `.await`; writes are rare and small. The `watch` counter is
what lets D3 work without polling: every loop that holds a read handle wakes when it advances.

### `ShellTool::execute` change

`ShellTool` gains `ShellTool::with_permissions(workspace_root, shell, limits, permissions)`.
`with_limits` and the already test-only `new` become `#[cfg(test)]` wrappers that call
`with_permissions` with `ShellPermissions::prompt_always()`, so every existing test that expects a
prompt (including one for `pwd`) keeps passing unchanged, and production calls only
`with_permissions` — no production-dead constructor is left behind for the next dead-code sweep
(#28) to remove.

```rust
async fn execute(&self, arguments: Value, mut context: ToolContext) -> Result<ToolOutput, ToolError> {
    let input = parse_shell_input_with_limits(&arguments.to_string(), &self.limits)?; // unchanged
    let mut gate = GateRequest::new(json!(input));
    match shell_segments::parse(&input.command) {
        ParseOutcome::Segments(segments) if self.permissions.permits(&segments) => {
            // gate.approval stays None -> Stage::Ready, exactly today's no-approval path.
        }
        ParseOutcome::Segments(segments) => {
            gate.approval = Some(approval(&input, self.permissions.propose_rules(&segments)));
        }
        ParseOutcome::Rejected => {
            gate.approval = Some(approval(&input, Vec::new()));
        }
    }
    context.permission(gate).await?;
    // unchanged from here
}
```

`approval(...)` builds today's `ToolApproval` (`title`, `command`, `timeout_ms`,
`workspace_root`, `shell`) plus `"propose_rules"`. An empty list is exactly the signal the panel
uses to hide "don't ask again", without a separate boolean.

### Agent-side changes (`loop_task.rs`, `loop_task/root_subagents.rs`, `subagents.rs`)

- **Plumbing.** `run_agent_loop` (`:672`) gains `shell_rules: Option<ShellPermissions>` (read
  handle) and `rule_writer: Option<SessionRuleWriter>` (root only). The read handle also goes
  into `CoordinatorConfig` (`subagents.rs:68`) so it reaches every child through `launch` →
  `child_task` (`loop_task.rs:367`), with `None` for the writer. Legacy entry points pass
  `None, None`. `MisoAgent::new` builds `ShellPermissions::new(config.permissions.shell,
  initial_session.permissions().shell)` and stores the read handle and writer (a new field next to
  `tool_limits`); `spawn` passes the read handle to `runtime_tools` → `ShellTool::with_permissions`.
- **Resync.** A helper `activate_session_rules(writer, session)` runs once at loop start and
  immediately after `*session = begin_new_session(...)` at the three `NewSession` sites
  (`:1764`, `:2014`, `:2175`), after `drain_children` has completed so no child is alive during
  the swap. (`prepare_activated_session` runs only at loop start, `:752`; at the `NewSession`
  sites the code after `*session = …` just clears `allow_startup_call`, sends the snapshot, and
  returns, so the resync goes directly after the assignment.)
- **Protocol.** `Command::ToolApproval` keeps its shape. Two new **unscoped** commands,
  `AddSessionShellRules(Vec<PermissionRule>)` and `RemoveSessionShellRule(PermissionRule)`, are
  handled in the startup, idle, and stream command states (safe mid-stream: they touch only
  Session rules, not turns, and persisting mid-stream already happens today via
  `enqueue_user_message`). They must be unscoped: `root_scoped_command`
  (`root_subagents.rs:151-162`) unwraps only `Cancel`/`ToolApproval`/`ExecuteApprovedTools`, so a
  `SessionCommand{root, …}` wrapper would be silently dropped. Children reject both:
  `child_command_allowed` (`loop_task.rs:1314`) drops them and `SubagentCoordinator::command`
  (`subagents.rs:153-168`) returns an error that surfaces as a `SessionEvent` Error.
- **Rule write helper.** `apply_session_rule_change` clones the `Session`, applies the change
  through a `Session` transition (which refuses a delegated session and enforces the bound),
  `persist_required`, commits the clone, then updates the writer's live state — the same
  clone → transition → persist → swap shape as the todo path. Failure handling follows the
  `ToolApproval` arm (`loop_task.rs:1920-1925`), not a `?` that would end the loop: a failed
  persist, or an over-bound `ShellRules`, leaves the live rules and the Session unchanged, surfaces
  an `AgentError`, and lets the loop continue (the approval that follows still succeeds). Used by
  `AddSessionShellRules` and `RemoveSessionShellRule`.
- **D1 — child remember.** "Don't ask again" sends `AddSessionShellRules(rules)` (unscoped) and
  then the owner-scoped `ToolApproval`; `ApprovalQueue::remember_commands(index)` builds both.
  The root applies the rules through `apply_session_rule_change` and the child only ever sees the
  plain approval. A child never writes rules to its own Session; `validate()` guarantees it.
- **D1/D3 race.** The root's rule write bumps the change counter, so a child (or the root) may
  auto-approve the waiting call via D3 before the explicit approval arrives. The late
  `ToolApproval` would then hit `approve_provider_tool` on an already-`Approved` item, which
  returns `InvalidToolStatus` today (`tool_item.rs:357-361`; the arm reports it as an error,
  `loop_task.rs:1914-1918`). Resolution: approving an already-`Approved` call is a no-op success
  in the `ToolApproval` arm, with a test. This is a small behavior change to that arm.
- **D3 — re-check on change.** Each loop that holds a read handle adds a `changed()` arm to
  the scheduler-busy `select!` (`loop_task.rs:893-991`): a call in `AwaitingApproval` keeps the
  scheduler non-idle (`scheduler.rs:418-420, 521-522`), so approvals wait there, not in the idle
  select (`:992-1019`), where an arm would never fire. Children run the same `run_agent_loop`, so
  one arm serves roots and children. Guard against a dropped writer: once the `watch::Sender` is
  gone `changed()` returns `Err` immediately, which in a `biased` select is a busy loop, so the
  arm is disabled after the first `Err` (and `prompt_always()`, which has no live writer, never
  registers it). On a change it re-parses each of *its own* `AwaitingApproval` shell calls'
  canonical command (`shell_segments::parse` + `permits`) and approves every now-matching one
  through a single-call approval helper extracted from the `ToolApproval` arm (approve these ids
  in one prepared clone, persist, snapshot, send the batch). Non-shell approvals are never
  auto-approved. It never sends `ExecuteApprovedTools`: execution stays an explicit user step.
  `ToolApproval` is not accepted while streaming, and a `watch` receiver keeps an unseen change, so
  a rule change that lands during a stream is applied when the loop next reaches that select.
  Re-parsing is cheap
  (small, already-capped strings) and avoids a cache nothing else needs.
- **Description.** The sentence at `src/agent/shell.rs:235` changes to something accurate and
  concise, e.g. "Commands matching a configured or previously-approved pattern run without a
  prompt; everything else requires user approval." Exact wording is an implementation nit.

### UI touches

- **Approval panel** (`approval_queue.rs`, `components/approval.rs`, `ui/realm/model.rs`,
  `ui/realm/types.rs`): a third action alongside Approve/Deny, "Approve, don't ask again for
  `<rules>`", enabled exactly when the selected call's parsed `propose_rules` is non-empty.
  `ApprovalQueue` gains `remember_commands(index)` next to `command_for`. It returns two
  commands: an unscoped `Command::AddSessionShellRules(rules)` and the ordinary owner-scoped
  `ToolApproval` built through the existing `scope()` (so a child's approval still reaches the
  child through the existing routing, and the rules land on the root Session because the add
  command is unscoped). `ApprovalQueue` parses `details.propose_rules` once on receipt, and
  because `ApprovalSurface` keeps its own copy of the batch (`components/approval.rs:18-25`), the
  parsed proposals are handed to the surface through its attribute (an extra field in the batch
  JSON it already receives, or a parallel attr), so the surface never re-parses strings.
  `ApprovalSurface::on` gets one new key and `UiMsg::ApprovalRemember(index)` routes through
  `model.rs` alongside `decide_approval`; the footer help text is updated. Copy states the rules
  apply to "this session and its Subagent Runs". Long-command clipping ("[N more lines] view all")
  is a rendering change in `lines()` with a per-call view-all toggle keyed by `tool_item_id` —
  Approve and the new option stay enabled regardless of length, no scroll-to-unlock. No layout
  changes beyond these; the broader visual redesign is separate, in-flight work.
- **`/permissions`**: `SlashCommandId::Permissions` becomes the 8th builtin
  (`registry.rs`), dispatched (`dispatch.rs`) to a new `SlashOutcome::OpenPermissions`, not
  `OpenPicker`. `registry_contains_all_v1_builtins` and the `[SlashCommand; 7]` array type update.
  A new `Id::Permissions` panel component, mounted and unmounted on demand like `QuestionPanel`
  (`model.rs:1180/1152`), renders three grouped sections (Session — editable; Config —
  read-only, annotated with the resolved `miso.toml` path; Default — read-only), with an
  "add a Session rule" text entry and a "remove" action on Session rows only. Add and remove send
  the unscoped `AddSessionShellRules`/`RemoveSessionShellRule`. The panel renders Session rules
  from the root `latest_session` (`model.rs:223`), so it always shows the root's rules even while a
  child's approval is on screen. Default rules, Config rules and the resolved config path reach the
  Model once, at startup, as a plain `EffectiveRules` snapshot: `MisoAppInputs` already carries
  `config: &Config` (`app.rs:126`), but `MisoUi` (`app.rs:136-140`) and `Model::new_with_io`
  (`model.rs:344-356`) do not, so the snapshot travels through `StartupSelectionMetadata` (or a
  setter like `set_agent_catalog`, `model.rs:360`), and `MisoAppInputs` gains a `config_path`.
  The Model never holds the live `ShellPermissions` handle.

## API Design

No provider-facing API changes — Permission Rules are entirely about whether Miso prompts
before running a Shell Call the model already requested; the tool's `shell` schema, the
Provider-visible result shapes, and Prompt Projection are untouched.

Internal contracts that change:

- `ToolApproval.details` (`src/tool/context.rs:68-72`, currently `{command, timeout_ms,
  workspace_root, shell}` for shell calls) gains `"propose_rules": [String]` — empty when the
  command didn't parse cleanly, non-empty (one glob per unmatched segment) otherwise. A missing
  key (a pre-feature record) reads as empty.
- `Command` (`src/agent/protocol.rs:89-131`) gains two unscoped variants, `AddSessionShellRules(Vec<PermissionRule>)`
  and `RemoveSessionShellRule(PermissionRule)`. `Command::ToolApproval` is unchanged, and approving
  an already-`Approved` call becomes a no-op.
- `ShellTool` gains `with_permissions`; `run_agent_loop`, `CoordinatorConfig`, `MisoAgent`, and
  `runtime_tools` gain the read handle (and the loop gains the root-only writer).
- `Session` gains a `permissions()` accessor and rule transitions; `SessionValidationError` gains
  `DelegatedSessionHasShellRules`.

## Data Model

**`Session` (`src/agent/types/mod.rs:83-95`)** is `Serialize`-only, so the field carries only the
serialize-side attribute; `default` belongs on `RawSession`:

```rust
#[serde(skip_serializing_if = "SessionPermissions::is_empty")]
permissions: SessionPermissions,   // private, like every other Session field
```

```rust
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionPermissions {
    #[serde(default)]
    pub shell: ShellRules,
}
```

`RawSession` (`:41-56`) gains the field with `#[serde(default)]` (`todos` has no
`skip_serializing_if` and is always written; only `pending_restorations` is omitted when empty, which
is the omit-when-empty precedent), and the `TryFrom<RawSession>`
destructure, `Default for Session` (`:198-210`), and the struct literal in
`session_serde_omits_runtime_settings` (`types/tests.rs:241`) are updated — a compile-time
checklist, not a design risk. Because `RawSession` has no `deny_unknown_fields` and the field
defaults, old v2 files load unchanged; because the field is omitted when empty, files without
rules still serialize to exactly the shape the three existing golden fixtures pin
(`src/session_store/golden_tests.rs`, `fixtures/*.json`), so **no format bump** — the marker stays
`miso-session-v2`. One new fixture, `root_session_with_shell_rules.json`, pins the shape with
rules. (A pre-feature binary reading a file with rules would ignore the field; acceptable
pre-v1.)

`validate()` (`:1448-1569`) gains `SessionValidationError::DelegatedSessionHasShellRules`, and the
bound (count, per-rule bytes) is enforced by `ShellRules`' own `TryFrom` at parse time, so an
out-of-bounds Session is rejected on load rather than truncated — the same "reject, don't drop"
posture as `validate_todos`/`MAX_TODOS` (`src/agent/todo.rs:3-4`), but carried by the type.

**`Config` (`src/config.rs:175-196`):**

```rust
#[serde(default)]
pub permissions: PermissionsConfig,
```

```rust
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct PermissionsConfig {
    #[serde(default)]
    pub shell: ShellRules,
}
```

Same shape as `ToolsConfig { limits: ToolLimits }` (`:151-155`), and it follows the same
parse-at-load posture as `NonZeroUsize` limits: a malformed or over-bound rule fails inside
`toml::from_str`, so the error carries the file path and the TOML line snippet
(`ConfigError::ParseError`) with no extra validation step.

No new persistent storage: everything durable already rides inside the existing `Session`
record via `SessionRuntime::persist` (`session_runtime.rs:88-101`); Config is file-based and
already loaded once at startup by existing machinery (`Config::load_from`, `config.rs:253-281`).

## Testing approach

Per ADR-0003, tests sit at component boundaries. Pure parsers and value types get unit tests
(`shell_segments::parse`, `PermissionRule::try_from`, `ShellRules`, `propose_rules`): they are
the public interface. Everything with an external dependency is driven through public inputs
and outputs: `ShellTool::execute` through a `ToolContext` and the gate it emits; the agent loop
through `Command`s and `AgentEvent`s using the `LoopHarness` (`loop_task/harness.rs`) with the
fake provider and store; the UI through `Model` messages and rendered frames; sessions by feeding
JSON (including invalid JSON such as a delegated session carrying rules) rather than
hand-building invalid domain objects. Subagent behavior (D1–D4) is tested in
`loop_task/root_subagent_tests.rs` and `child_tests.rs`; the mixed permitted/prompted batch
follows `tests/agent_loop/approvals.rs:188`.

## Trade-offs

**Approach chosen — decide in `ShellTool`, before the gate, via a shared read handle.**
Reuses the scheduler's existing no-approval path unchanged; the only new runtime state is one
`Arc<RwLock<ShellRules>>` plus a `watch` counter, with a type-level read/write split. Complexity:
medium — the segment lexer is the bulk of the work; the rest is small, mechanical additions to
already-established patterns (Session field, Config field, Agent-side effect application).

**Alternative considered — a new scheduler stage that consults permissions for every tool.**
Would centralize the "does this call need approval" decision in `scheduler.rs`. Rejected: the
scheduler is shared by every tool kind and only `shell` ever sets `approval`; a permissions hook
in its generic path is a bigger blast radius for a decision only one tool needs, and it would
still need the same per-Session-mutable handle threaded in.

**Alternative considered — UI-side auto-approve.** The UI could hold its own copy of the rules
and click "Approve" when a matching call arrives. Rejected: per the domain model, the UI
presents Agent-owned data and has no independent execution context, and it would duplicate the
matching logic across layers.

**Alternative considered — rules inside `SessionKind::Root`.** Makes "a child cannot hold rules"
unrepresentable rather than validated. Rejected for now: it changes the serialized shape of
`kind` and touches every `SessionKind::Root` match, for a guarantee the transition guard plus the
read/write handle split already gives. Revisit if a second root-only field appears.

**Known limitations (accepted, not defects):**
- No way to tell, from the UI or the durable record, whether a completed call ran because a
  rule matched or because a human clicked Approve — both render identically. Deliberate.
- `propose_rules` proposes one specific glob shape per unmatched segment; a user who wants a
  different shape (broader or narrower) can't get it from "don't ask again" — they can hand-edit
  Config or add a different Session rule via `/permissions`.
- Rules are matched only against the lexed word-only structure; a command that is
  semantically identical but spelled differently (`git log` vs `git log --`) may or may not match
  the same rule — rules are literal-word globs, not semantic equivalence classes.
- A rule added while a stream is running applies to calls checked after the write; a call
  already gated under the old rules is re-checked (D3) when its loop next reaches the
  scheduler-busy select, since `ToolApproval` is not accepted while streaming.
- A rule-permitted shell call is an ordinary no-approval call, so it can run during provider
  streaming and alongside other ready tools (`src/agent/CONTEXT.md:208`), and, like an
  approved shell call today, it carries no exclusive resource (`GateRequest::new` leaves
  `exclusive_resource: None`, `context.rs:81-88`), so it has no mutation exclusion against a
  same-target write or edit. What is new is the timing: shell never ran mid-stream before this
  feature. Accepted: it follows from the not-a-security-boundary framing, and holding
  permitted calls until the stream ends would need a scheduler or gate change this design
  deliberately avoids. Note that "exactly like `todo`" understates this.
- Children read root rules live (D2), so a rule removed mid-run takes effect for a child's very
  next call, but does not revoke a call that was already approved.

## Open Questions

Three design-level questions were put to the human for sign-off; all three were confirmed as this
design recommended, with no changes:
- The shared-handle approach (see "Why a shared handle, not a per-call value") — confirmed.
- The config scaffold stays absent (see below) — confirmed.
- No audit marker for rule-permitted vs. manually-approved calls (see Known Limitations) — confirmed.

Resolved in the 2026-09-29 revision:
- Session format: additive, no marker bump (omit-when-empty), one new golden fixture.
- Root-only rules: enforced by the delegated-session validation error and transition guard, not by
  restructuring `SessionKind`.

Remaining, deferred to implementation as noted at each item (not blocking):

1. **How to split a command into segments without a C dependency.** *Resolved in T2–T4.* The
   first attempt used `tree-sitter` + `tree-sitter-bash` (the approach Codex uses to unpack
   `bash -lc` scripts), but both compile C through `cc`, which the project does not otherwise
   need, and the grammar is bash-only while commands may run under zsh. It also surprised us
   twice: `&>/dev/null` has the same destination node as `>/dev/null`, and words after a redirect
   are folded into the redirect node, silently dropping them from the segment. Two pure-Rust
   replacements were spiked against one table of 102 cases: `brush-parser` 0.4 (a real bash
   parser, but 16 new crates including three proc-macro crates, and it still needs our own
   character allow-list on its `Text` pieces because `*.rs` and `a{b,c}` arrive as plain text) and
   the hand-written lexer above. Neither offered a better API than `Segment { words }`, since
   rules match on literal words. The lexer was chosen: no dependencies, about 130 lines we own,
   and fail-closed by construction. It was validated differentially with `brush-parser` as an
   oracle: over 3M random shell-ish strings, every command the lexer accepted was also accepted
   by brush with identical words (0 divergences in 225,085 accepted strings). That check found
   one real hole, reserved words such as `if true; then ls; fi` lexing as plain commands, which
   is why they are rejected as the program word. The fuzz is not kept in the tree because it
   needs brush as a dev-dependency.
2. **First-run config scaffold:** confirmed absent (`default_config_toml`, `config.rs:515-552`
   gets no `[permissions]` section) — an absent key already deserializes to an empty rule set via
   `#[serde(default)]`, and the `[tools.limits]` scaffold's fully-populated style exists to show
   tunable numeric defaults, which doesn't apply to a section that ships with zero default rules.
3. **Exact widget/interaction design for `/permissions`'s add/remove flow.** This design commits
   to the panel's contents, the read-only/editable split per source, and its mount model;
   concrete keybindings and layout are `spec-plan`/implementation-time detail, consistent with not
   designing the approval panel's layout here either.

## Review response (2026-10-09)

`/code-review rq` on the implemented branch found one Critical issue and several smaller ones;
the owner's decisions are recorded in ADR-0005 and implemented as tasks T27 to T31.

- **Threat model:** an aligned model is assumed. Built-in Defaults must be safe on their own;
  rules a user chooses to grant (`python *`) are the user's call. Review finding S5 (widening to
  `bash *`) is accepted as is.
- **Safe Defaults (T27):** the Default list above is minimal and flagless. Lexer fixes from the
  same review: `=` never starts a word even after an empty quote pair (`echo ""=ls` is `=ls` in
  zsh), zsh-only reserved words (`repeat foreach nocorrect end always`) are rejected as the
  program word and never proposed as a rule, a literal `*` argument never produces a proposal
  (`rm -rf '*'` would otherwise offer the glob `rm -rf *`), and exactly one trailing `;` is
  accepted.
- **Workspace-boundary guard (T28):** `ShellPermissions` holds a `WorkspaceScope` (the Workspace
  Root plus read-only workspaces) and exposes one entry point,
  `evaluate(&str) -> Verdict { Permitted, Prompt { offer } }`. It lexes, applies the guard, then
  the rules. `ShellTool::approval_for` and the loop's `recheck_waiting_approvals` both call it, so
  the permit decision has one owner. A guard hit yields `Prompt` with an empty offer.
- **Read-only workspaces, phase A (T29):** `[permissions] read_roots` in `miso.toml`, a typed
  `ReadRoot`, wired into the `read` tool's existing extra read roots and into the guard for
  read-only Default segments only. `/permissions` lists them. Runtime add/remove and an approval
  panel action are phase B (follow-up epic).
- **UI and session (T30):** the approval surface scrolls to keep the selected call's proposal block
  and key footer visible; an explicit deny now wins over a rule's automatic approval of a call
  that has not started (`Approved` may become `Denied` until `ExecuteApprovedTools`).
- **Cleanup (T31):** test-only production surface (`effective()`/`EffectiveRules`,
  `Session::replace_shell_rules`) and the module-wide `expect(dead_code)` are removed.
- **Deferred:** the remaining review findings are tracked in beads epic miso-jod8.

## Domain terms

This design adds **Permission Rule**, **Default Permissions** and **Session Rules** to the
glossary (`src/agent/CONTEXT.md`, and root `CONTEXT.md` where the Shell Tool and Approval Batch
entries live). Approval Batch's `_Avoid_: permission policy` line stays; Permission Rule is the
sanctioned term for a shell glob that skips the prompt. The change also amends three existing
entries: Shell Tool ("requests an **approved** one-shot Shell Call" is now conditional on
Permission Rules), the launch-time settings snapshot rule (`src/agent/CONTEXT.md:181`, with the D2
exception: Subagent Runs read the Delegating Session's Permission Rules live), and the
no-approval-calls line (`src/agent/CONTEXT.md:208`, which now includes rule-permitted shell
calls). Prose in this document says Subagent Run and Delegating Session where the glossary does;
"delegated Session" appears only for the `SessionKind::Delegated` type.

## Decision Records

- [ADR-0001: Approved unsandboxed shell execution](../../adr/0001-approved-unsandboxed-shell-execution.md) — superseded in part by:
- [ADR-0004: Shell Permission Rules are not a security boundary](../../adr/0004-shell-permission-rules.md)
- [ADR-0003: Type-driven simplification and file size](../../adr/0003-type-driven-simplification-and-file-size.md) — governs how the rule, rule-set, and command-parse types are shaped here.
