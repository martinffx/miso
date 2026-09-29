# Shell Permission Rules

Status: approved (2026-09-27) — ready for `spec-plan`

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

- Argument-path checks ("is this path outside the workspace").
- Per-program flag denylists or special-casing (no `sed -i`, `find -exec`, `rg --pre`, etc.).
- Deny rules, rule precedence, or anything that removes a rule once granted.
- A scroll-to-unlock gate on long commands before Approve is clickable.

ADR-0003 states this framing as the durable decision record; this design implements it.

## Scope

**In scope:**

- A `Permission Rule` domain concept (a shell glob) and three rule sources — Default, Config,
  Session — combined by union with no precedence.
- A tree-sitter-bash-backed parser (`shell_segments`) that splits a canonical command into
  pipeline/`;`/`&&`/`||` segments and fails closed (prompts) on anything it cannot parse into a
  word-only command sequence.
- Per-segment matching: every segment of a command must match some effective Permission Rule
  for the whole call to skip approval; one unmatched segment means the whole call still prompts.
- Making `ShellTool` skip `gate.approval` when every segment matches, reusing the scheduler's
  existing no-approval `Stage::Ready` path — no scheduler changes.
- A "don't ask again" choice on the existing approval panel that appends proposed rules to
  `Session.permissions.shell` and auto-approves matching sibling calls already waiting in the
  same Approval Batch.
- `[permissions] shell = [...]` in `~/.config/miso/config.toml`, read once at startup, never
  written by Miso.
- A `/permissions` slash command that lists the effective rule set grouped by source, letting
  Session rules be added/removed (Config and Default stay read-only in that view).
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
- Any config file the user hasn't created; Miso does not write `[permissions]` into the
  first-run config scaffold (see Open Questions).

## User Stories

**US-1 (must):** As a user, I want routine read-only commands (`ls`, `git status`, `cat`, …) to
run without a prompt, so that I only get interrupted for calls that actually need a decision.
- Given the agent issues `git status`, when every segment of the canonicalized command matches
  a Default Permission Rule, then the call executes with no approval prompt and no `AwaitingApproval`
  state — it goes straight through the scheduler's existing `Stage::Ready` path.

**US-2 (must):** As a user, I want to always-allow my project's build/test commands, so that I
don't have to approve `cargo test` every session.
- Given `~/.config/miso/config.toml` contains `[permissions]\nshell = ["cargo test *"]`, when the
  agent runs `cargo test --lib`, then the call skips approval; when it runs `cargo publish`,
  then it still prompts (no partial-token matching past `*`'s own segment).

**US-3 (must):** As a user reviewing an approval prompt, I want to approve once and not be
asked again for that shape of command this session, so that repeated variations of a call I've
already vetted stop interrupting me.
- Given a call awaiting approval whose command parsed cleanly into segments, when I choose
  "Approve, don't ask again for `<rules>`", then those rules are appended to
  `Session.permissions.shell` and the call proceeds; a later call in the same session matching
  those rules skips approval.
- Given a call whose command the parser structurally rejected (has_error, disallowed node,
  substitution, redirect outside the allowed three forms, …), when I view the approval prompt,
  then "don't ask again" is not offered — only plain Approve/Deny, because there is no clean
  per-segment glob to propose.

**US-4 (should):** As a user deciding one call in a multi-call Approval Batch, I want my
"don't ask again" choice to also clear other pending calls in that same batch that it now
covers, so that I don't re-approve the same shape of command twice in one batch.
- Given a batch has two `AwaitingApproval` calls both shaped like `git log --oneline -n *`,
  when I approve the first with "don't ask again", then the second call's chip flips to
  Approved automatically without a separate click.

**US-5 (should):** As a user, I want to see and manage what's currently letting commands skip
approval, so that the behavior isn't a black box.
- Given I run `/permissions`, when the panel opens, then I see every effective Permission Rule
  grouped by source (Session, Config with its file path, Default); I can add or remove a
  Session rule; Config and Default rules are read-only there.

**US-6 (must — the safety-relevant story):** As a user, I want any command that doesn't parse
cleanly, or where even one segment of a multi-segment command doesn't match a rule, to still
prompt exactly as it does today, so that Permission Rules never silently widen what runs
unattended.
- Given `git status; rm -rf /tmp/x`, when `git status` matches Default but `rm -rf /tmp/x`
  matches nothing, then the whole call prompts — Permission Rules never partially trust a call.

## Constraints

- Unix-only, same as the rest of the shell tool (ADR-0001); no change here.
- Commands are already capped at `shell_command_bytes` (default 4096) before this feature sees
  them; rule matching operates on that same canonicalized, length-bounded string.
- No sandbox exists and none is being added — restated from Framing because it drives every
  matching-scope decision below.
- `tree-sitter` and `tree-sitter-bash` are new dependencies; nothing in the current dependency
  tree provides shell parsing (confirmed: no existing `shell_segments`-shaped module in `src/`).
- Union-only permission composition: nothing added here may remove or override a rule from
  another source. There is no rule-precedence concept to design.

## Context

### What exists today

The Shell Tool (`src/agent/tools/shell.rs`) is one `Tool` implementation registered once into
an `Arc<ToolRegistry>` when `agent_task_with_skills` starts (`src/agent/loop_task.rs:101`,
`ShellTool::with_limits` call at line 132). That registry is immutable for the lifetime of the
agent task — it is built once at process/task startup, not once per Session, and survives
across `NewSession`/`SwitchSession`. This matters: any state ShellTool needs that varies
per-Session (the Session-sourced rules) cannot simply be a field baked in at construction; it
has to be a handle the Agent can update after the fact while ShellTool keeps reading it.

`ShellTool::execute` (`src/agent/tools/shell.rs:59-103`) parses the input, unconditionally
builds a `GateRequest` with `gate.approval = Some(ToolApproval { title, details })`
(lines 73-81), and calls `context.permission(gate).await?` (line 82). `GateRequest::new`
(`src/tool/context.rs:82-88`) defaults `approval` to `None`; `ToolContext::permission` is
one-shot (a second call fails with `protocol_error`) and simply forwards the `GateRequest` to
the scheduler over a channel, blocking until a decision arrives.

The scheduler already branches on whether `approval` is populated. In `receive_signal`
(`src/tool/scheduler.rs:361-386`), a `Signal::Gate` sets `state.stage` to `AwaitingApproval`
when `gate.request.approval.is_some()`, otherwise straight to `Ready` (and pushes onto the
ready queue immediately, line 383-385). This is the exact path a permitted call should take —
confirmed no scheduler change is needed, only that `ShellTool` needs to sometimes leave
`gate.approval` as `None`.

`start_provider_tool_item` (`src/agent/types.rs:1010-1038`) requires the `ToolItem` to be in
`Approved` status when the tool's own recorded `approval` is `Some(..)`, and accepts `Pending`
otherwise — so a permitted call (no approval recorded) flows to `Running` the same way any
non-approval tool (e.g. `todo`) already does. No change needed here either.

`Session` (`src/agent/types.rs:15-28`) already has the exact field-addition precedent this
feature needs: `pub(crate) todos: Vec<TodoItem>` at line 18 with `#[serde(default)]` at line 17.
`Session::default()` (line 469) and the `session_serde_omits_runtime_settings` test
(line 1903, constructs a `Session` struct literal) both enumerate every field and will fail to
compile until the new field is added to each.

Critically, `todos` is not touched inside `TodoTool` at all — `TodoTool::execute`
(`src/agent/tools/todo.rs`) is stateless; it validates input and calls
`context.permission(GateRequest::new(snapshot))` with no approval, and it is the **Agent**, in
`loop_task.rs`'s `SchedulerEvent::Finished` handler (`src/agent/loop_task.rs:1898-1939`), that
special-cases `tool.name() == "todo"` (line 1912-1914) and writes `settling.todos = update.todos`
(line 1920) after the call completes. This is the established pattern for "a tool's effect
touches Session state": the tool stays dumb, the Agent applies the effect. Shell Permission
Rules cannot follow this pattern exactly, because the decision this feature makes (skip
approval or not) has to happen *inside* `ShellTool::execute`, before the gate is even sent —
by the time the Agent sees a `SchedulerEvent`, the approval-or-not decision has already been
baked into the `GateRequest`. So `ShellTool` itself needs read access to the effective rule
set at call time; only the *appending* of new Session rules (from "don't ask again") follows
the todo pattern of "the Agent writes to Session state after the fact."

`Command::ToolApproval { tool_item_id: ItemId, approved: bool }` (`src/agent/protocol.rs:109-112`)
is handled in `loop_task.rs` starting at line 1290. `approval_batch()` (`loop_task.rs:2504-2542`)
assembles the `ApprovalBatch` DTO sent to the UI; only calls with `approval.is_some()` should
ever appear there, which is already true today by construction (the field name suggests it
already filters or is only ever populated for `AwaitingApproval` items — confirmed by the
scheduler-stage logic above, since a permitted call never reaches `AwaitingApproval`).

Two Command variants matter for the "refresh on session change" requirement:
`Command::NewSession` and `Command::SwitchSession(Uuid)`, handled in `loop_task.rs` at lines
1401 and 1451 respectively. **Correction to prior research:** `begin_new_session` and
`activate_switch` are not functions defined in `loop_task.rs` — they are methods on
`SessionRuntime` (`src/agent/session_runtime.rs:111` and `:125`), *called from*
`loop_task.rs` at lines 1415 and 1479 (the brief's "~1415, ~1478" call-site line numbers are
correct; the attribution of the method bodies to `loop_task.rs` was not). `begin_new_session`
returns a fresh `Session::with_settings(...)`; `activate_switch` returns the recovered
`Session` for the target id. Both replace `*session` wholesale in `loop_task.rs` right after
the call (lines 1415, 1483) — that replacement point, in `loop_task.rs`, is where the Agent's
live Permissions handle needs to be resynced to the new session's `permissions.shell`, not
inside `SessionRuntime` itself (which has no reason to know about Permission Rules).

`Session::validate` (`src/agent/types.rs:1482`) opens by calling
`super::todo::validate_todos(&self.todos)` — the direct precedent for validating the new
`permissions.shell` field the same way, with the same "reject on load, don't silently drop"
posture as `validate_todos`/`MAX_TODOS` (`src/agent/todo.rs:3-4, 44`).

The model-facing tool description ("Execute a non-interactive command with {shell} -c from the
Workspace Root. Every command requires user approval.") lives in
`shell_tool_definition_with_limits` at `src/agent/shell.rs:214-219` — line 219 is the exact
sentence that becomes false once approval is conditional and needs rewriting.

Config today (`src/config.rs`) is a flat `Config` struct (`:89-106`) with a nested
`ToolsConfig { limits: ToolLimits }` (`:75-79`) — the precedent for adding a sibling
`permissions: PermissionsConfig` field, `#[serde(default)]`, following the exact same shape.
`write_default_config`/`default_config_toml()` (`:458-501`) fully populates `[tools.limits]`
with concrete values on first run; seeding a `[permissions]` section the same way is a genuine
open question, not obviously the right call, since populating it with an empty `shell = []`
adds scaffold noise for a section most users will never touch (see Open Questions).

The slash-command pattern (`src/ui/realm/slash/registry.rs`, `dispatch.rs`, `picker.rs`) is
confirmed exactly as described: `BUILTIN_COMMANDS: [SlashCommand; 6]` (registry.rs:3-52) with
one entry per command (`help`, `clear`, `quit`, `model`, `theme`, `mode`), a matching
`SlashCommandId` enum (registry.rs:54-62), and `dispatch()` (dispatch.rs:11-21) mapping each id
to a `SlashOutcome`, most commonly `OpenPicker(PickerKind)`. `PickerKind`/`PickerState`
(picker.rs) implement a single-select, type-to-filter list (`Commands`, `Help`, `Models`,
`Themes`, `Modes` today) that closes on selection. `/permissions` needs richer interaction —
add/remove a Session rule, not just select-and-close — so it is a new dedicated panel
component (like `src/ui/realm/components/approval.rs` or `todos.rs`, both existing precedents
for a non-Picker Agent-state panel), registered into the slash dispatch table the same way,
but not shoehorned into `PickerState`'s select-one model.

The approval panel (`src/ui/realm/components/approval.rs`) holds an `ApprovalBatch`, per-call
`selected`/`scroll` state, and a `warning_consumed` flag for the first-batch-only unsandboxed
warning; `ApprovalDecision` (`src/agent/protocol.rs:70-74`) is `Awaiting | Approved | Denied`.
Adding a third choice ("don't ask again") does not need a new `ApprovalDecision` variant — the
outcome is still `Approved`, just with an accompanying `remember: Vec<String>` sent back on
`Command::ToolApproval`.

### Research table

| Concern | Existing code | Decision | Current requirement |
|---|---|---|---|
| Canonical command | `parse_shell_input_with_limits`, `src/agent/shell.rs:122` | reuse | Match rules against the exact bytes already canonicalized and length-capped for approval/execution (US-1–US-6) |
| Approval-gate construction | `ShellTool::execute`, `src/agent/tools/shell.rs:59-103` | modify | Skip `gate.approval` when every segment matches (US-1, US-2); keep building it, with proposed rules attached, when not (US-3, US-6) |
| No-approval execution path | `Stage::Ready` branch, `src/tool/scheduler.rs:361-386`; `start_provider_tool_item`, `src/agent/types.rs:1010-1038` | reuse | A permitted call must execute exactly like today's non-approval tools, no new scheduler stage (US-1) |
| Per-call approval decision | `Command::ToolApproval` handling, `src/agent/loop_task.rs:~1290` | modify | Add `remember: Vec<String>`; append to Session, refresh the live handle, auto-approve matching siblings in the batch (US-3, US-4) |
| Batch assembly for the UI | `approval_batch()`, `src/agent/loop_task.rs:2504-2542` | reuse | Only non-permitted calls ever appear here — already true by construction (US-1, US-6) |
| Session persistence | `Session` struct field pattern (`todos`, `src/agent/types.rs:15-28`) | modify | Add `permissions: SessionPermissions { shell: Vec<String> }`, `#[serde(default)]`, update `default()`/`validate()`/the serde test (US-3) |
| Session-effect-after-tool-runs pattern | `SchedulerEvent::Finished` todo special-case, `src/agent/loop_task.rs:1898-1939` | reuse (partially) | Appending remembered rules to `Session.permissions.shell` follows this "Agent writes after the tool's gate settles" shape; the pre-gate match decision does not, and needs a live handle instead (US-3) |
| New session / switch session | `SessionRuntime::begin_new_session`/`activate_switch` (`src/agent/session_runtime.rs:111,125`), called from `loop_task.rs:1415,1479` | modify (call site, not the methods) | Resync the live Permissions handle's Session component to the new/switched Session right after `*session` is replaced (US-1, US-3) |
| Config plumbing | `Config`→`ToolsConfig`→`ToolLimits` chain (`src/config.rs:75-106`) → `agent_task_with_skills` (`src/agent/loop_task.rs:101,132`) → `ShellTool::with_limits` | modify | Add a parallel `permissions: PermissionsConfig` on `Config`, read once at startup, threaded the same way (US-2) |
| Shell parsing | none in the repo today | new | Word-only-command-sequence parsing per segment, ported from Codex (US-1, US-2, US-3, US-6) |
| Slash command registration | `BUILTIN_COMMANDS`, `SlashOutcome::OpenPicker`, `PickerKind` (`src/ui/realm/slash/*`) | modify (registration only; new component, not a `Picker`) | `/permissions` opens a rule-management panel (US-5) |
| Model-facing tool description | `src/agent/shell.rs:219` | modify | Description must not claim universal approval once it's conditional (US-1) |
| Existing mixed-batch test precedent | `generic_approval_batch_waits_for_all_gates_without_blocking_ready_work`, `tests/agent_loop.rs:7888` | reuse (as a pattern) | Regression coverage for a batch mixing permitted and prompted calls (US-1, US-4, US-6) |

## Architecture

### New modules

**`src/agent/shell_segments.rs`** — the only file that imports `tree_sitter`/`tree_sitter_bash`
types. Exposes:

```rust
pub struct Segment { pub words: Vec<String> }

pub enum ParseOutcome {
    Segments(Vec<Segment>),  // structurally valid word-only command sequence
    Rejected,                 // has_error, disallowed node/token, unsupported redirect, etc.
}

pub fn parse(canonical_command: &str) -> ParseOutcome;
```

Internally ports Codex's `try_parse_word_only_commands_sequence`
(`~/code/codex/codex-rs/shell-command/src/bash.rs:29-98`, confirmed against the checkout) and
`is_literal_word_or_number` (`:260-274`, confirmed: rejects a word starting with `=` or
containing any of `{ } * ? [ ] \ ~ ^ # $` or a backtick) verbatim, including the double-quoted
`string_content`-only rule. One deviation from Codex: the allow-lists gain the three redirect
forms `2>&1`, `>/dev/null`, `2>/dev/null` — Codex allows none. Codex's `ALLOWED_KINDS` (11
node kinds: `program, list, pipeline, command, command_name, word, string, string_content,
raw_string, number, concatenation`) and `ALLOWED_PUNCT_TOKENS` (`&& || ; | " '` plus
whitespace) are otherwise reused exactly as-is. The precise tree-sitter-bash grammar node
kinds for the redirect forms (likely something like `redirected_statement`/`file_redirect`/
`file_descriptor`, but not present in Codex's file since Codex disallows redirects outright)
need confirming against the crate's `grammar.js` during implementation — this design fixes the
*behavior* (exactly those three forms, nothing else) and leaves the exact grammar node names as
an implementation detail (see Open Questions).

A segment boundary is `|`, `;`, `&&`, `||` at the top level (the `pipeline`/`list` structure
tree-sitter already gives us); `*` in a rule never crosses one of these, which is enforced
structurally by matching one `Segment` (one `command` node's words) against one rule at a time
— there is no separate "don't cross separators" check needed because rules are matched
per-`Segment`, and a `Segment` by construction cannot contain a separator.

**`src/agent/shell_permissions.rs`** — the matching/proposal engine, with no tree-sitter
dependency. Exposes:

```rust
pub struct ShellPermissions {
    default_rules: Vec<Rule>,                       // built-in, fixed at construction
    config_rules: Vec<Rule>,                        // from Config, fixed at construction
    session_rules: Arc<RwLock<Vec<Rule>>>,          // mutable; swapped/grown by the Agent
}

impl ShellPermissions {
    pub fn new(config_rules: Vec<String>, session_rules: Vec<String>) -> Self;
    pub fn permits(&self, segments: &[Segment]) -> bool;               // every segment matches
    pub fn propose_rules(&self, segments: &[Segment]) -> Vec<String>;  // one glob per unmatched segment
    pub fn replace_session_rules(&self, rules: Vec<String>);           // NewSession/SwitchSession
    pub fn remember(&self, rules: Vec<String>);                        // append, dedupe
}
```

A `Rule` is a whitespace-tokenized sequence of literal words with an optional trailing `*`
meaning "any number of trailing words, including zero." Rules are simple enough (they're
either hand-written Default Permissions, or short user-authored config/session strings like
`"cargo test *"`) that they do not need tree-sitter to tokenize — a plain whitespace split
is enough, and using the same heavyweight parser for both the untrusted model-issued command and
the trusted rule strings would be over-engineering for no behavioral benefit. `permits` requires
every `Segment` produced by `shell_segments::parse` to match at least one rule from the union of
all three sources; **`ParseOutcome::Rejected` always means "prompt, propose nothing"** — a
structural parse failure never reaches `permits`/`propose_rules` at all.

`propose_rules` derives one glob per segment that failed to match any rule: `program` alone for
most commands, `program subcommand` for the tools the discovery call named as subcommand-shaped
(`git`, `cargo`, `npm`, `go`, `docker`) followed by `*`, e.g. a `cargo publish --dry-run` segment
proposes `cargo publish *`. This is the "clean per-segment glob" the approval panel's "don't ask
again" option needs; when `shell_segments::parse` returned `Rejected`, there are no `Segment`s to
propose from, so the option is simply omitted (US-3's second scenario).

Default Permissions are the literal list from discovery, built as a `const`/static `Vec<Rule>`
at `ShellPermissions` construction — no config, no I/O:

```
ls *, pwd, cat *, head *, tail *, wc *, grep *, rg *, fd *, tree *, which *, echo *,
git status*, git diff *, git log *, git show *, git branch
```

(Deliberately: bare `pwd` and bare `git branch`, with no trailing `*`, only match the exact
argument-less invocation — `git branch -a` still prompts, matching discovery's decision to keep
Default Permissions narrow and add anything broader via Config instead.)

### Why a shared handle, not a per-call value

`ShellTool` lives inside an `Arc<ToolRegistry>` built once at agent-task startup
(`agent_task_with_skills`, `loop_task.rs:101-138`) and is never reconstructed across
`NewSession`/`SwitchSession`. Default and Config rules are genuinely static for the process's
life (Config is read once at startup; nothing reloads it), so they can be plain fields set at
construction. Session rules are not static — they grow via "don't ask again" and get replaced
wholesale on `NewSession`/`SwitchSession` — so they need to be behind interior mutability that
both `ShellTool::execute` (read side, synchronous check before the gate) and `loop_task.rs`
(write side: append on remember, replace on session change) can reach without threading a
`&mut Session` into the tool. `Arc<std::sync::RwLock<Vec<Rule>>>` is enough: reads are quick,
uncontended, and never held across an `.await`; writes are two rare, small operations
(append-and-dedupe, or swap-in-a-new-Vec). `ShellTool::with_limits` gains a `permissions:
ShellPermissions` (or an `Arc<ShellPermissions>`) parameter; `agent_task_with_skills` builds
one `ShellPermissions` from `Config.permissions.shell` and the initial `Session.permissions.shell`,
clones the `Arc` into `ShellTool`, and keeps its own clone to hand to `loop_task.rs`'s command
loop for the write side. `Session.permissions.shell` remains the durable source of truth
(serialized on every persist); the `Arc<RwLock<...>>` is a live mirror the Agent keeps in sync
with it, the same relationship the in-memory `session` value already has with the on-disk
`SessionRecord`.

### `ShellTool::execute` change

```rust
async fn execute(&self, arguments: Value, mut context: ToolContext) -> Result<ToolOutput, ToolError> {
    let input = parse_shell_input_with_limits(...)?;           // unchanged
    let mut gate = GateRequest::new(json!(input));
    match shell_segments::parse(&input.command) {
        ParseOutcome::Segments(segments) if self.permissions.permits(&segments) => {
            // gate.approval stays None -> Stage::Ready, exactly today's no-approval path.
        }
        ParseOutcome::Segments(segments) => {
            gate.approval = Some(ToolApproval {
                title: "Run shell command".into(),
                details: json!({
                    "command": input.command, "timeout_ms": input.timeout_ms,
                    "workspace_root": ..., "shell": ...,
                    "propose_rules": self.permissions.propose_rules(&segments),
                }),
            });
        }
        ParseOutcome::Rejected => {
            gate.approval = Some(ToolApproval { title: ..., details: json!({ ..., "propose_rules": [] }) });
        }
    }
    context.permission(gate).await?;
    // unchanged from here
}
```

`propose_rules: []` in `details` is exactly the signal the approval panel uses to hide the
"don't ask again" option (US-3's second scenario) without needing a separate boolean.

### Agent-side changes (`loop_task.rs`)

- `Command::ToolApproval { tool_item_id, approved, remember: Vec<String> }` (new field). On
  `approved && !remember.is_empty()`: call `permissions.remember(remember.clone())` (appends,
  dedupes) and mirror the same list into `session.permissions.shell` (the durable copy) before
  persisting — same "Agent applies the tool's Session-shaped effect" pattern the `todo`
  special-case already uses in `SchedulerEvent::Finished`, just triggered from the approval
  command handler instead, since that is where the remembered rules originate.
- Same handler then re-scans the *other* `AwaitingApproval` calls still in the current batch:
  for each, re-run `shell_segments::parse` + `permissions.permits` against its stored canonical
  command (available on the `ApprovalCall`/`ToolItem`'s recorded `approval.details.command`),
  and for any that now match, apply the existing single-call `approved: true` decision path to
  it too. Re-parsing on demand is cheap (small, already-capped strings) and avoids adding a
  cache that nothing else needs.
- `Command::NewSession` (`loop_task.rs:1401-1424`) and `Command::SwitchSession`
  (`loop_task.rs:1451-1507`): immediately after `*session = session_runtime.begin_new_session(...)`
  (line 1415) and `*session = next_session` (line 1483), call
  `permissions.replace_session_rules(session.permissions.shell.clone())` so `ShellTool`'s live
  view matches the just-activated Session before any new call can be issued against it.
- `Session::validate` (`types.rs:1482`) gains
  `shell_permissions::validate_session_rules(&self.permissions.shell)?` as its first check,
  mirroring `validate_todos` — bounded count and per-rule length, rejecting on load rather than
  silently truncating (same posture as `validate_todos`/`MAX_TODOS`).
- The model-facing description at `src/agent/shell.rs:219` changes from "Every command requires
  user approval" to something accurate but still concise, e.g. "Commands matching a configured
  or previously-approved pattern run without a prompt; everything else requires user approval" —
  exact wording is an implementation nit, not a design decision.

### UI touches

- **Approval panel** (`src/ui/realm/components/approval.rs`): a third action alongside
  Approve/Deny, "Approve, don't ask again for `<rules>`", enabled exactly when the current
  call's `details.propose_rules` is non-empty; on selection, sends
  `Command::ToolApproval { tool_item_id, approved: true, remember: propose_rules.clone() }`.
  Long-command clipping ("[N more lines] view all") is a rendering change inside the same
  component, not a new one — Approve/the new option stay enabled regardless of length, no
  scroll-to-unlock. This design does not touch the panel's layout beyond adding this one option
  and the clip/view-all affordance; the broader visual redesign is separate, in-flight work.
- **`/permissions`**: a new `SlashCommandId::Permissions` entry in `BUILTIN_COMMANDS`
  (`registry.rs`), dispatched (`dispatch.rs`) to a new outcome — not `OpenPicker`, since the
  interaction (add/remove a Session rule, browse three grouped read-only-or-not lists) doesn't
  fit `PickerState`'s single-select-and-close model. A new panel component, structurally a
  sibling of `approval.rs`/`todos.rs`, renders three grouped sections (Session — editable;
  Config — read-only, annotated with the config file path; Default — read-only) and handles an
  "add a Session rule" text entry plus a "remove" action on Session rows only. Adding/removing
  a Session rule immediately calls `permissions.remember`/an equivalent removal path and updates
  `session.permissions.shell`, persisted the same way any other Session mutation is.

## API Design

No provider-facing API changes — Permission Rules are entirely about whether Miso prompts
before running a Shell Call the model already requested; the tool's `shell` schema, the
Provider-visible result shapes, and Prompt Projection are untouched.

Internal contracts that change:

- `ToolApproval.details` (`src/tool/context.rs:69-72`, currently `{command, timeout_ms,
  workspace_root, shell}` for shell calls) gains `"propose_rules": Vec<String>` — empty when
  the command didn't parse cleanly, non-empty (one glob per unmatched segment) otherwise.
- `Command::ToolApproval` (`src/agent/protocol.rs:109-112`) gains `remember: Vec<String>`,
  empty for a plain Approve/Deny, non-empty for "don't ask again."
- `ShellTool::with_limits` gains a `permissions: ShellPermissions` (or `Arc<ShellPermissions>`)
  constructor parameter, threaded from `agent_task_with_skills` the same way `tool_limits`
  already is.

## Data Model

**`Session` (`src/agent/types.rs:15-28`):**

```rust
#[serde(default)]
pub(crate) permissions: SessionPermissions,
```

```rust
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionPermissions {
    #[serde(default)]
    pub shell: Vec<String>,
}
```

Added the same way `todos` is (`#[serde(default)]`, same struct-literal position), so old
Session Records without the field deserialize to an empty rule set. `Session::default()`
(`:469`) and `session_serde_omits_runtime_settings` (`:1903`) both need the new field added to
their struct literals — this is a compile-time-enforced checklist, not a design risk.

`Session::validate` gains a bound, mirroring `MAX_TODOS`/`validate_todos`
(`src/agent/todo.rs:3-4,44`): a small `MAX_SESSION_PERMISSION_RULES` and
`MAX_PERMISSION_RULE_BYTES` constant pair in `shell_permissions.rs`, rejecting (not truncating)
an out-of-bounds Session on load.

**`Config` (`src/config.rs:89-106`):**

```rust
#[serde(default)]
pub permissions: PermissionsConfig,
```

```rust
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct PermissionsConfig {
    #[serde(default)]
    pub shell: Vec<String>,
}
```

Same shape as `ToolsConfig { limits: ToolLimits }` (`:75-79`). No validation beyond the same
count/length bounds applied to Session rules (reuse the same constants) — malformed individual
rule *strings* (e.g. unmatched quoting) are not specially rejected; a rule that can never match
anything real is a user-authoring mistake with no security consequence, consistent with the "not
a security boundary" framing, and adding syntax validation here is exactly the kind of hardening
the human ruled out.

No new persistent storage: everything durable already rides inside the existing `Session`
record via `SessionRuntime::persist` (`session_runtime.rs:94-109`); Config is file-based and
already loaded once at startup by existing machinery (`Config::load_from`, `config.rs:170-188`).

## Trade-offs

**Approach chosen — decide in `ShellTool`, before the gate, via a shared Permissions handle.**
Reuses the scheduler's existing no-approval path unchanged; the only new runtime state is one
`Arc<RwLock<Vec<Rule>>>` shared between one tool and the command loop. Complexity: medium — the
tree-sitter port is the bulk of the work; the rest is small, mechanical additions to
already-established patterns (Session field, Config field, Agent-side effect application).

**Alternative considered — a new scheduler stage that consults permissions for every tool.**
Would centralize the "does this call need approval" decision in `scheduler.rs` instead of
inside `ShellTool`. Rejected: the scheduler is shared by every tool kind, not just shell, and
today only `shell` ever sets `approval` at all — adding a permissions hook to the scheduler's
generic path is a bigger blast radius for a decision that only one tool needs, and it would
still need the same shared, per-Session-mutable handle threaded in from somewhere, so it buys no
simplicity over deciding locally in `ShellTool`.

**Alternative considered — UI-side auto-approve.** The UI could hold its own copy of the
Permissions set and silently click "Approve" the instant a matching call arrives, without
`ShellTool` ever leaving `gate.approval` empty. Rejected: per the existing domain model (and the
shell-tool spec's own words), "the UI presents Agent-owned data and has no independent
execution context" — the UI is deliberately not a decision-maker over Execution Gates. This
alternative would also duplicate the matching logic in two languages/layers (Rust core +
whatever the realm/UI layer needs) for the exact scenario (racing session-switch, racing a
second remember) that the shared-handle approach avoids by only ever deciding in one place.

**Known limitations (accepted, not defects):**
- No way to tell, from the UI or the durable record, whether a completed call ran because a
  rule matched or because a human clicked Approve — both render identically. Deliberate, not a
  gap: this isn't a security boundary, so the audit distinction has no consumer.
- `propose_rules` proposes one specific glob shape per unmatched segment; a user who wants a
  different shape (broader or narrower) can't get it from "don't ask again" — they can still
  hand-edit Config or add a different Session rule via `/permissions`.
- Rules are matched only against the tree-sitter-parsed word-only structure; a command that is
  semantically identical but spelled differently (`git log` vs `git log --`) may or may not
  match the same rule depending on how it tokenizes — expected, not a bug, since rules are
  literal-word globs, not semantic equivalence classes.

## Open Questions

Three design-level questions were put to the human for sign-off; all three were confirmed as this
design recommended, with no changes:
- The `Arc<RwLock<Vec<Rule>>>` shared handle (see "Why a shared handle, not a per-call value") — confirmed.
- The config scaffold stays absent (see below) — confirmed.
- No audit marker for rule-permitted vs. manually-approved calls (see Known Limitations) — confirmed.

Remaining, deferred to implementation as noted at each item (not blocking, not re-opened by the above):

1. **Exact tree-sitter-bash grammar node names for the three allowed redirect forms.** This
   design fixes the behavior (`2>&1`, `>/dev/null`, `2>/dev/null`, nothing else); the concrete
   node-kind strings from the crate's grammar need confirming during implementation, since
   Codex's reference file never allows redirects and so never names them.
2. **First-run config scaffold:** confirmed absent (`default_config_toml`, `config.rs:466-501`
   gets no `[permissions]` section) — an absent key already deserializes to an empty rule set via
   `#[serde(default)]`, and the `[tools.limits]` scaffold's fully-populated style exists to show
   tunable numeric defaults, which doesn't apply to a section that ships with legitimately zero
   default rules.
3. **Exact widget/interaction design for `/permissions`'s add/remove flow.** This design commits
   to the panel's contents and read-only/editable split per source; the concrete keybindings and
   layout are `spec-plan`/implementation-time detail, consistent with the instruction not to
   design the approval panel's layout in this document either.

## Decision Records

- [ADR-0001: Approved unsandboxed shell execution](../../adr/0001-approved-unsandboxed-shell-execution.md) — superseded in part by:
- [ADR-0003: Shell Permission Rules are not a security boundary](../../adr/0003-shell-permission-rules.md)
