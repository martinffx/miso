# ADR-0005: Commands That Reach Outside The Workspace Always Prompt

## Status

Accepted. Amends [ADR-0004](0004-shell-permission-rules.md): its first rejection (argument-path
checks) is superseded here; its other rejections stand.
Amended by [ADR-0016](0016-auto-approval-by-a-decision-model.md): when Auto Approval is
enabled, calls flagged by the workspace-boundary guard are reviewed by the Decision Model
and may be approved once without adding a persistent rule.
Amended by [ADR-0017](0017-yolo-mode.md): under Yolo Mode the guard refuses instead of prompting (a refusal is final and is not sent to the Decision Model), except for a program run by a path outside the workspace, which follows the rules. Its decision 8 also lets a sandboxed call name paths below `/tmp`.
Amended by [ADR-0018](0018-os-native-shell-sandbox.md): in `on` mode the guard is skipped for
sandboxed calls, which are not gated. [ADR-0023](0023-permissions-decide-the-sandbox-contains.md)
reverses that: the guard applies in every mode.
A `!` command the user types is never prompted for: see [ADR-0001: prioritize user-requested tool work](0001-prioritize-user-requested-tool-work.md).

## Context

A code review of the shell permission rules found that the built-in Default Permissions matched
on the program word plus `*`, so they accepted any flags. `rg --pre CMD`, `fd -x CMD`,
`git diff --output=FILE` and `tree -o FILE` run programs or overwrite files with no prompt, out of
the box. Separately, nothing stopped a rule-permitted command from reading or writing paths
outside the project (`cat /Users/me/.ssh/id_rsa`).

ADR-0004 rejected argument-path checks and per-program flag denylists as compensating controls
for a sandbox Miso does not have. The owner revisited that for two reasons: built-in defaults must
be safe on their own, and leaving the project directory is a decision the user wants to make
every time, not once per rule.

The working assumption is an **aligned model**: Miso is not hardened against a deliberately
hostile or prompt-injected model, and rules the user chooses to grant (`python *`) are the
user's responsibility. This matches how other agents without a sandbox describe their stance
(isolation, such as a container or VM, is the strong control).

## Decision

1. **Default Permissions are minimal and flagless.** Only programs with no switch that executes
   another program or writes a file: `ls`, `pwd`, `cat`, `head`, `tail`, `wc`, `grep`, `which`,
   `echo`, `git status`, `git branch`. Programs with such switches (`rg`, `fd`, `tree`,
   `git diff/log/show`) are removed from the defaults rather than patched with a denylist, which
   would be incomplete now or after a tool upgrade. Per-program flag denylists therefore remain
   rejected.

2. **A workspace-boundary guard runs before any rule.** If a shell command has a path argument that
   resolves outside the Workspace Root and outside every read-only workspace, the call always
   prompts, whichever Default, Config or Session rule would otherwise match. Such a prompt offers
   no "don't ask again" rule, because a rule could never take effect.
   - A path argument is a word that contains `/` or is `..`. The program word is exempt: rules
     already match it literally.
   - A path is resolved lexically against the Workspace Root, with no filesystem access. An
     absolute path or a `..` that climbs out of the root is outside.

3. **Read-only workspaces.** `[permissions] read_roots = [...]` in `miso.toml` names extra
   directories the agent may read (for example another repository to study). They are parsed once
   into a typed value (absolute, existing, canonical). The `read` tool may read them without a
   prompt. For shell commands a path inside a read-only workspace passes the guard **only when
   every segment of the command is a read-only Default**; any other program there still prompts.
   Adding read-only workspaces at runtime is a later change.

## What this is still not

Not a sandbox, and deliberately simple: it prevents mistakes by an aligned model. It does not
follow symlinks, look inside flag values (`--file=/etc/x`), or see what a program opens by
itself. It is conservative and will sometimes prompt when it did not need to
(`echo /etc/passwd`).
The ADR-0001 authority model is unchanged: an approved call runs unsandboxed with Miso's full OS
authority.

## Consequences

Out of the box, no built-in rule has a switch that runs another program or writes a file, and no
rule-permitted command leaves the project without the user being asked. The one accepted gap is
`git status`: git runs hooks named in the repository's own config (`core.fsmonitor`), and the
write and edit tools can change `.git/config` without a prompt, so an aligned model's stance is
what keeps that safe. Reconsider if Miso must defend against a prompt-injected model, or if write
and edit gain an approval gate or refuse `.git/`. Users who work across repositories add
the other repositories to `read_roots`. Some harmless commands that mention an absolute path now
prompt. The read-only-workspace boundary is enforced by the shell guard and the `read` tool only.
