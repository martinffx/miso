# ADR-0017: Yolo Mode Refuses Instead Of Prompting

## Status

Accepted. Amends [ADR-0001](0001-approved-unsandboxed-shell-execution.md) (approval before every
shell call; recovery never restores execution authority), [ADR-0004](0004-shell-permission-rules.md)
(rules decide what skips approval) and [ADR-0005](0005-workspace-boundary-guard.md) (the guard
prompts). Builds on [ADR-0016](0016-auto-approval-by-a-decision-model.md) (Auto Approval). The
guard and the fail-closed lexer themselves are unchanged.
Amended 2026-12-29: decision 8 lets a sandboxed call use the shared temp dir and redirect to files.
Amended 2026-12-30: an approved clean-context build carries the planning Session's setting
(decisions 4 and 5, [ADR-0026](0026-plan-tool.md)).
Amended by [ADR-0022](0022-mcp-servers.md): with Yolo Mode on, an MCP call is permitted without a prompt. It is never refused, because the guard and the lexer do not apply to it.

## Context

Long unattended runs stall on shell prompts. Session rules such as `*` cover readable, in-workspace
commands, but a command the lexer cannot read, or one that reaches outside the workspace, still
stops the run until a human answers. The user wants a mode in which the run never waits on a shell
prompt.

## Decision

1. **Yolo Mode refuses instead of prompting.** With it on, `ShellPermissions::evaluate` returns
   `Verdict::Refused(RefusalReason)` for a command it cannot read or that leaves the workspace, and
   `Permitted` for everything else, with one exception (decision 2). A refusal creates no approval
   item: the model gets a `yolo_refused` tool failure naming the reason. For an outside-workspace
   refusal the model is told to work within the workspace and, if the task needs something outside
   it, to tell the user; for an unreadable command it is told to rewrite it as plain commands
   without reaching outside the workspace.

2. **The guard and the lexer stay.** The ADR-0005 workspace-boundary guard still runs first, and
   anything the lexer cannot read still fails closed, which under Yolo Mode means a refusal. Yolo
   Mode skips the rules, so nothing would vet a program word that is a path outside the workspace
   (`/usr/bin/git`, `../other/deploy.sh`). Such a command is not refused: it goes through the
   Permission Rules exactly as with Yolo Mode off, and is permitted if every segment matches a
   rule, otherwise it prompts. This is the only prompt under Yolo Mode. Yolo Mode trusts an
   aligned model to write plain commands (ADR-0005's stance); it is not a sandbox and permitted
   calls run unsandboxed with full authority (ADR-0001).

3. **Yolo Mode is persisted on the root Session.** Resume restores it. This departs from
   ADR-0001's "recovery never restores execution authority" for this flag only. Calls that were in
   flight when Miso stopped are still interrupted on recovery and need a new Provider call.
   (Amended 2026-12-31: in a turn that continues, a root's or a Subagent's, a running `read` or
   `skill` call runs again and a call that had not started passes the gate again, under the
   restored flag, unless its response was unfinished. Any other running call is still
   interrupted.)

4. **A new Session starts with Yolo Mode off, except a clean-context build.** `/clear` and
   `/restart` before the first turn begin a Session without it. The setting belongs to the
   Session, not the process. A Session built from an approved plan starts with the planning
   Session's setting, on or off: the user turned it on, and only the user's approval carries it
   over. Nothing is saved to `miso.toml`.

5. **Only the user toggles it.** The single entry point is `Action::SetYolo(bool)`, sent by the
   `/yolo` slash command or by the Client at attach when `miso --yolo` is given. The one other way
   a Session gets it is the carry in decision 4. No tool, model
   output or delegated agent can send it; a `SetYolo` addressed to a child Session is rejected as
   `ChildNotWaiting`. Delegated agents read the root's value live, so a toggle applies to their
   next shell call.

6. **Rechecks are unchanged.** The root Session's rules and yolo flag travel through one watched
   `SessionPermissions` value. A waiting call rechecked as `Permitted` starts; one rechecked as
   `Refused` or `Prompt` stays as a prompt. There is no retroactive denial.

7. **With Auto Approval (ADR-0016).** Yolo decides first for a call evaluated while Yolo Mode is
   on. A refused call is a tool failure, creates no waiting item, and never reaches the Decision
   Model. Only a call yolo leaves waiting (a program path outside the workspace that no rule
   matches) is reviewed when Auto Approval is on. A call that was already waiting when Yolo Mode
   was turned on is rechecked as decision 6 describes and, if it still waits, is reviewed like
   any other waiting call. There is no retroactive refusal.

8. **A sandboxed call may use the shared temp dir.** While Yolo Mode is on and a Sandbox
   ([ADR-0018](0018-os-native-shell-sandbox.md)) is active, a call that is not an Unsandboxed
   Request may name paths below `/tmp` (`/private/tmp`), never the directory itself, and may
   redirect with `> file` or `2> file` to one literal path there or in the workspace. Agents write
   logs this way, and the refusals stalled runs. The guard is lexical, so a symlink planted in the
   shared `/tmp` could lead anywhere; the Sandbox is what stops it, which is why the allowance
   needs one. With Yolo Mode off nothing changes: such a call prompts and offers no rule, so a
   saved `rm *` never covers `/tmp`. The recheck of a waiting call (decision 6) never applies the
   allowance: `/reload` may have changed the Sandbox since the call was planned. A program run from `/tmp` still goes through the rules.

## Considered Options

Rejected for decision 8: a private temp dir per Session (commands that name `/tmp` would still be
refused); allowing `/tmp` without a Sandbox (a planted symlink or script would act with full
authority); `$TMPDIR` (the lexer reads no variables, and it can name any directory).

Rejected: yolo as a Session rule `*` (it cannot refuse without prompting and hides an authority
mode in the rule list); a second watch channel (duplicates the rule recheck); prompting on
unreadable commands under yolo (stalls unattended runs).

## Consequences

An unattended run does not stall on a shell prompt except for a program path outside the
workspace that no rule matches, and the reason is named in the failure. The user accepts that
every readable, in-workspace command runs without being shown, and that resuming a Session
restores that authority without asking again.

Downgrade cost: the log records the flag as a new `SessionField`, so a Session Log with a Yolo
event cannot be read by a binary that predates it (`LogError::Corrupt`). Logs without the event
load unchanged and no format bump is made. This is accepted.

Limitation: the `question` tool still pauses an unattended run until the user answers. Agents
that habitually write `$(…)`, subshells or heredocs see refusals until they rewrite; widening the
lexer is a separate change.

Accepted: under decision 8 a call can delete or change other programs' files in `/tmp` without
asking; the Sandbox lets it write there.

Limitation: the guard is lexical and still does not see flag values (`--out=/x`, `-C/x`,
`of=/x`), code inside interpreter arguments (`sh -c '…'`), a bare `cd` (moves to `$HOME`) or
symlinks. These run unprompted under Yolo Mode. Yolo Mode relies on an aligned model; a
container or VM is the real isolation.
