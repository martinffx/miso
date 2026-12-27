# ADR-0026: Review the active draft through a built-in plan tool

## Status

Accepted. Amends [ADR-0007](0007-minimal-terminal-only-scope.md) to add `plan`
to the root tools. See the [design](../specs/2026-12-27-plan-tool/design.md).

## Context

A skill can describe a review process. Only Miso can change Mode for the next
provider call, present the exact text to a person and move one Client to a new
Session. A Subagent cannot take those decisions for the root.

## Decision

Give the root one tool for entering Plan Mode, managing a project draft and
requesting review. Limit its writes to generated draft files. Keep the active
filename in the Session Log and read the Markdown from disk.

Bind a decision to the Session and the displayed review. Reread the draft
before either build. A change requires another review. The Agent supplies the
verified path and text. The Daemon moves the requesting Client once a fresh
Code Session accepts the task. Approval through the terminal works independently
of prompts, chat assent and tool permissions.

Plan Mode leaves out only the tools made to change files, `write` and `edit`. The
shell stays under its usual permission rules, because a plan needs search, history
and issue commands.

## Consequences

A shell command that a rule, Yolo Mode, Auto Approval or the user lets through can
change project files in Plan Mode. Only the prompt asks the model not to.

The file remains available after building. Users manage old drafts themselves.
A whole-file update can replace concurrent edits. A crash during handoff can
leave a new Session running with the original draft still active.

Older logs resume without an active draft. Older readers cannot replay new
active-plan events or decode a pending review. Keep a compatible binary for
these Sessions when downgrading. The first release with this change must raise
`MIN_SUPPORTED` so Clients and Daemons agree on the new Session data and actions.
