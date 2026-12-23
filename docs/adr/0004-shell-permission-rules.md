# ADR-0004: Shell Permission Rules Are Not A Security Boundary

## Status

Accepted. Partly superseded by [ADR-0005](0005-workspace-boundary-guard.md): the first
rejection below (argument-path checks) was reversed; the other rejections stand.
Amended by [ADR-0016](0016-auto-approval-by-a-decision-model.md): when Auto Approval is
enabled, a Decision Model may rule on waiting calls and its rulings are recorded on the
Tool Item and shown to the user or assistant.
Amended by [ADR-0017](0017-yolo-mode.md): Yolo Mode skips rule matching, except for a program run by a path outside the workspace, which follows the rules.
Amended by [ADR-0018](0018-os-native-shell-sandbox.md): Permission Rules apply only to gated
calls, and never approve an Unsandboxed Request. [ADR-0023](0023-permissions-decide-the-sandbox-contains.md)
reverses both: every Shell Call the model makes is gated, and Config and Session rules may
clear an Unsandboxed Request.
Amended by [ADR-0022](0022-mcp-servers.md): MCP calls have MCP Rules of their own (`server/tool`, `server/*`), with the same purpose and the same union of Config and Session sources, no deny and no precedence. They are not shell globs and they are not a security boundary either.

## Context

ADR-0001 requires explicit user approval before every Shell Call. That remains correct, but it
makes routine, harmless commands (`ls`, `git status`, `cat some/file`) cost the same attention
as commands that genuinely need a decision. Miso needs a way to let matching commands skip the
prompt without changing what ADR-0001 actually protects.

Discovery repeatedly pulled toward building this as a security feature: argument-path checks
("outside the workspace"), per-program flag denylists (`sed -i`, `find -exec`, `rg --pre`),
deny rules with precedence over allow rules, and a scroll-to-unlock gate before a long command
could be approved. Each is a reasonable thing to want *if* Miso had a sandbox. It doesn't, and
isn't getting one.

## Decision

Shell Permission Rules exist only to reduce prompt frequency. They are explicitly not a
security boundary: if the agent wants to run something harmful, it still can, the same way it
already can today after any single human approval, because Miso executes shell commands
unsandboxed with its full process authority (ADR-0001) and that does not change.

A Permission Rule is a shell glob. The effective set for a Session is the union of three
sources — built-in Default Permissions, user-authored Config (`~/.config/miso/miso.toml`,
never written by Miso), and Session (grown only by explicit "don't ask again" choices, scoped
to that Session). "Don't ask again" offers the exact command segment and never a wildcard: a
wildcard on a launcher or interpreter (`sh *`, `python *`) would approve arbitrary code. A user
who wants a wildcard writes it in Config or adds it as a Session rule in `/permissions`. Union only: no source can deny or override a rule from another source. Session rules are the
one mutable source and the user may remove them (via `/permissions`); Config and Default rules
are read-only. "Session" here means the root Session and every agent it delegates to: rules
live on the root Session (`SessionKind::Root`, so a delegated session cannot hold them), and
delegated agents consult them live rather than snapshotting them. A command skips approval only when
every pipeline/`;`/`&&`/`||` segment of it matches some rule in that union; one unmatched
segment means the whole call still prompts, exactly as it does today.

Explicitly rejected, and not to be reconsidered without a new ADR:

- Argument-path checks (whether a path argument falls outside the workspace). *Superseded by
  ADR-0005, which adds a workspace-boundary guard.*
- Per-program flag denylists or special-casing of specific tools' flags.
- Deny rules, or any precedence between rule sources.
- A scroll-to-unlock gate that disables Approve until a long command has been fully viewed.

These were all proposed during discovery as hardening. They were rejected because they only
make sense as compensating controls for a sandbox Miso does not have, and adding them would
misrepresent Permission Rules as a security feature they are not. If Miso ever adds a real
sandbox, these become worth reconsidering on their own merits — as ADR-0001 already notes, that
remains a future decision, not one this ADR forecloses.

Rules are parsed into a valid type once, at the boundary where they enter (config load, session
load, the approval prompt), per ADR-0003 (type-driven simplification); nothing downstream
re-validates a rule string. Loading is lenient: an invalid, duplicate or over-bound stored rule is
dropped with a warning rather than making the config or session unreadable. The offer reaches the
approval prompt as typed data on the approval request, not as JSON the UI re-parses.

This supersedes ADR-0001's statement that "every shell call requires explicit user approval":
approval is now conditional on Permission Rules, but ADR-0001's authority model — unsandboxed
execution with Miso's full OS authority and inherited environment, once any call in a session
has been approved at all — is otherwise unchanged and remains in force.

## Consequences

Users stop being prompted for commands that match a rule, which is the entire point. Miso gains
a small amount of durable Session state (remembered rules) and a small amount of user-facing
config surface, both purely advisory to the approval prompt and neither read nor enforced by
anything resembling a security check. Nothing about what an approved call can do changes: a
permitted call and a manually-approved call have identical authority and identical execution
behavior, and are rendered identically to the user — there is deliberately no record of *why*
a given call didn't need approval, because that distinction has no security or operational
consequence worth tracking. A permitted call is an ordinary no-approval call, so it can run during Provider streaming and alongside other ready tools; that timing difference is accepted. A future decision to add real sandboxing would need to revisit this
ADR's rejections list, not extend it.

The persisted session format is `miso-session-v3`, a deliberate pre-v1 break from v2 (shell rules
moved onto `SessionKind::Root`; old files are not migrated, the same policy as dd88d8d).
