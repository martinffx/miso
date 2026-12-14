# Yolo Mode

## Problem

- Shell calls prompt unless every segment matches a Permission Rule (ADR-0004), and the
  workspace-boundary guard always prompts (ADR-0005). Long agent runs stall waiting for a human.
- Who: a user running an aligned model they trust, who wants the run to go unattended.
- Today: they add broad Session or Config rules (`*`), but unreadable commands and commands
  outside the workspace still stop the run with a prompt.

## Scope

- **In scope:** a root-Session Yolo Mode under which shell calls skip prompts (except a program run by a path
  outside the workspace, which follows the rules); `miso --yolo`;
  a `/yolo` toggle; a status bar badge; persistence with the Session; delegated agents follow it.
- **Out of scope:** widening the shell lexer (`$(…)`, subshells, heredocs); relaxing the workspace guard;
  a config key turning yolo on for every Session; approval gates for other tools.

## User Stories

- US-1 (must): As a user, I want `miso --yolo` so that readable, in-workspace shell calls run
  without a prompt.
  - Given a yolo Session, when the model calls `cargo test` in the workspace, then it runs with no
    approval item.
- US-2 (must): As a user, I want yolo to refuse instead of prompt so that the run never stalls.
  - Given a yolo Session, when the model calls an unreadable command (`echo $(date)`) or one with a
    path outside the workspace (`cat /etc/hosts`), then no prompt appears and the model receives a
    `yolo_refused` tool failure naming the reason and asking it to rewrite the command.
- US-3 (must): As a user, I want `/yolo` so that I can turn it on and off mid-Session.
  - Given yolo off, when I run `/yolo`, then the status bar shows `yolo` and later shell calls
    are evaluated under yolo.
  - Given yolo on, when I run `/yolo`, then the badge disappears and later calls prompt as usual.
- US-4 (must): As a user, I want delegated agents to follow the root's yolo state live.
  - Given a running Subagent Run, when I toggle yolo, then its next shell call is evaluated under
    the new state.
- US-5 (must): As a user, I want resume to restore yolo.
  - Given a saved yolo Session, when I run `miso -r <id>`, then yolo is on.
  - Given a yolo Session, when I run `/clear` (or `/restart` before the first turn), then the new
    Session starts with yolo off: yolo belongs to the Session, not the process.
- US-6 (must): As a user, I want only myself to control yolo.
  - No tool, model output or delegated agent can send `SetYolo`.

## Constraints

- **Aligned-model stance (ADR-0005):** yolo trusts the model to write plain commands. Anything the
  lexer cannot read fails closed, which here means a refusal, not a prompt.
- The workspace-boundary guard is unchanged and still runs first.
- Not a sandbox (ADR-0001, ADR-0004): permitted calls run unsandboxed with full authority.
- Layering (ADR-0008): the UI changes yolo only through an `Action`; the Agent owns the state.
- Copy-on-write Session with `Same` detection (ADR-0012); typed O(1) selectors (ADR-0013).
- Files under 1000 lines (ADR-0003).

## Context

- `ShellTool::approval_for` (`src/agent/tools/shell.rs`) asks `ShellPermissions::evaluate`
  (`src/agent/shell_permissions.rs`) for a `Verdict` (`Permitted` or `Prompt { offer }`).
  `evaluate` order: unreadable → Prompt; leaves workspace → Prompt; all segments match → Permitted.
- Only `shell` requests approval; `write`/`edit` take the gate for scheduling only.
- Session Rules live on `SessionKind::Root` (`src/agent/types.rs`) and reach `ShellPermissions`
  through a `watch` channel. `RuleWatch` (`src/agent/agent_loop/rule_watch.rs`) wakes the loop on
  change, and waiting approvals are rechecked (`rule_tests/waiting_approval_recheck.rs`).
- Rule edits travel as `Action::AddSessionShellRules` / `RemoveSessionShellRule`
  (`src/agent/protocol.rs`) handled by the root loop.
- The TUI is a Client of the Agent daemon (ADR-0015); launch flags live on `Cli` (`src/cli.rs`).
- Slash commands are registered in `src/command/registry.rs`; Client-only builtins resolve in the
  Client.
- A Session rule `*` is already valid and covers readable, in-workspace commands, but it cannot
  refuse without prompting.

| Concern | Existing solution | Decision | Current requirement |
|---------|-------------------|----------|---------------------|
| Shell verdict | `ShellPermissions::evaluate`, `Verdict` | modify | US-1, US-2 refuse instead of prompt |
| Root-only state | `SessionKind::Root { shell }` | modify | US-4, US-5 |
| Live propagation to children | `watch` of Session Rules | modify | US-3, US-4 |
| Recheck on change | `RuleWatch` + waiting recheck | reuse | US-3 |
| Session edit action | `Action::AddSessionShellRules` pattern | new (`SetYolo`) | US-3, US-6 |
| Launch flag | `Cli` (clap) | modify | US-1 |
| Slash command | `command/registry.rs` | modify | US-3 |
| Status display | `status_bar.rs` | modify | US-3 |
| Persistence | session store, golden fixtures | modify | US-5 |
| Workspace guard | `WorkspaceScope` | reuse | Constraint |

## Architecture

- **State:** `SessionKind::Root` gains `yolo: bool` next to `shell: ShellRules`. A Delegated
  Session holds none and reads the root's value.
- **Propagation:** the value `ShellPermissions` watches becomes `SessionPermissions { rules, yolo }`
  (one channel), so `RuleWatch` and the existing recheck fire on a toggle with no new wake path.
  `SessionRuleWriter::sync(&Session)` publishes both.
- **Decision (functional core):** `Verdict` gains `Refused(RefusalReason)`, with
  `RefusalReason::{Unreadable, OutsideWorkspace}`. `evaluate` reads one snapshot:
  - unreadable → yolo ? `Refused(Unreadable)` : `Prompt { offer: [] }`
  - leaves workspace → yolo ? `Refused(OutsideWorkspace)` : `Prompt { offer: [] }`
  - otherwise → yolo ? `Permitted` : today's rule match.
  - A program word that is a path outside the workspace skips the yolo `Permitted`: it goes through the rules and may prompt.
- **Effect (edge):** `ShellTool` maps `Refused` to
  `ToolError::failure("yolo_refused", message)` before calling the gate, so no approval item is
  created and nothing is shown to the user beyond the failed Tool Item.
- **Recheck:** the Composer is locked while an approval waits, so the user cannot run `/yolo`
  then, but the recheck still runs on any change to the watched value (a rule edit, or a toggle
  from another Client), so a waiting call rechecked as `Permitted` starts. One rechecked as `Refused` or
  `Prompt` stays waiting: the user is already looking at it. No retroactive denial.
- **Commands:** the root loop handles `Action::SetYolo(bool)` like rule edits: copy-on-write on
  the root Session (no-op when the value is unchanged, so nothing is published), then
  the writer syncs. A `SetYolo` addressed to a child Session is rejected as
  `Rejection::ChildNotWaiting`, the same gate that stops a child taking any non-approval action.
- **Client:** `--yolo` makes the Client send `SetYolo(true)` once it's attached (new, `-c` or
  `-r`), which reuses the toggle path. `/yolo` is Client-resolved and sends `SetYolo(!current)`
  from the Agent Store selector.
- **UI:** a `yolo(session) -> bool` O(1) selector; the status bar shows a `yolo` badge; the
  `/permissions` panel shows the state.
- **Tested through:** `ShellPermissions::evaluate` (verdict table); the loop harness (refusal,
  recheck, child follows root, `SetYolo` no-op); store round-trip; CLI parse; status bar line.

| Module grown | What it gains |
|---|---|
| `agent/shell_permissions.rs` | `RefusalReason`, `Verdict::Refused`, yolo in the watched value, `sync` publishes it |
| `agent/tools/shell.rs` | map `Refused` to `yolo_refused` |
| `agent/types.rs` | `yolo` on `SessionKind::Root`, accessor and mutator |
| `agent/protocol.rs` | `Action::SetYolo(bool)` |
| `agent/agent_loop.rs` | handle `SetYolo` (next to rule edits; move it out if the file grows past its limit) |
| `session_store.rs` | defaulted `yolo` field |
| `cli.rs`, `app/remote.rs` | `--yolo`, send on attach |
| `command/registry.rs` | `/yolo` |
| `ui/realm/components/status_bar.rs`, `permissions.rs` | badge, state line |

## API Design

- Protocol: `Action::SetYolo(bool)`, idempotent under its Request Id like other Actions. The reply
  is the usual acceptance; a request addressed to a child Session is rejected (`ChildNotWaiting`).
- Tool failure contract: code `yolo_refused`; message
  `"Yolo Mode refused this command: it could not be read. Rewrite it as plain commands, without
  reaching outside the workspace."` or `"Yolo Mode refused this command: it reaches outside the
  workspace. Work within the workspace; if the task needs something outside it, tell the user."`
- CLI: `miso --yolo [-c | -r <id>]`.
- Slash: `/yolo` takes no arguments (`BuiltinTakesNoArguments` otherwise).

## Data Model

- The root Session in the stored format gains `"yolo": true`, written only when true and read
  with a default of `false`, so older files load unchanged and no format bump is needed. Add a
  golden fixture in `src/session_store/golden_tests.rs`.
- **Downgrade cost:** the log records yolo as a new `SessionField`, so a Session Log holding a
  Yolo event is unreadable by a pre-yolo binary (unknown field, `LogError::Corrupt`). Accepted;
  recorded in ADR-0017.
- A new Session (`/clear`, `/restart` before the first turn) starts with yolo off.

## Trade-offs

- **Rejected: yolo as a Session rule `*`.** It needs no new state, but it cannot refuse without
  prompting, so runs still stall, and it hides an authority mode in the rule list.
- **Rejected: a second watch channel.** It duplicates `RuleWatch` and the recheck.
- **Rejected: prompt on unreadable commands in yolo.** It breaks unattended runs. With the
  aligned-model stance, refusing and letting the model rewrite is enough.
- **Accepted: persisted authority.** Resuming restores yolo, which departs from ADR-0001's "recovery
  never restores execution authority" for this flag. In-flight calls are still revoked on
  recovery. Record this in a new ADR.
- **Limitation:** agents that habitually write `$(…)`, subshells or heredocs will see refusals
  until they rewrite. (The lexer already reads `2>&1`, `>/dev/null` and `2>/dev/null`.) Widening
  it is a separate change.

## Terminology

- **Yolo Mode** (root `CONTEXT.md`): the user-controlled root-Session setting under which shell
  calls skip prompts: readable, in-workspace calls run and all others are refused, except a
  program run by a path outside the workspace, which follows the Permission Rules.
  _Avoid_: bypass, dangerous mode. It is not a **Mode** (prompt selection); keep the two apart.

## Docs to update during implementation

- Root `CONTEXT.md` (Yolo Mode), new ADR-0017 (unattended refusal and persisted authority;
  amends ADR-0001/0004/0005 without changing the guard), `README.md`, `docs/usage.md`.

## Open Questions

- The glossary term "Yolo Mode" sits close to **Mode**. This spec keeps it with an explicit
  _Avoid_ note; rename it (e.g. "Unattended") before implementation if you prefer.
