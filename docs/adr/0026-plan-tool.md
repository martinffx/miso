# ADR-0026: Review the active draft through a built-in plan tool

## Status

Accepted. Amends [ADR-0007](0007-minimal-terminal-only-scope.md) to add `plan`
to the root tools. See the [design](../specs/2026-12-27-plan-tool/design.md).
Amended 2026-12-30: the tool's actions, the review and what a build carries (see
below).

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
A whole-file write can replace concurrent edits. A crash during handoff can
leave a new Session running with the original draft still active.

Older logs resume without an active draft. Older readers cannot replay new
active-plan events or decode a pending review. Keep a compatible binary for
these Sessions when downgrading. The first release with this change must raise
`MIN_SUPPORTED` so Clients and Daemons agree on the new Session data and actions.

## Amendment 2026-12-30: targeted edits, a fullscreen review and notes

The design is in [`specs/2026-12-30-plan-mode/design.md`](../specs/2026-12-30-plan-mode/design.md).

**Decision.**

- In Code the tool has `enter`. In Plan it has `write`, which creates the draft or
  replaces the active one, `edit`, which replaces a unique piece of text unless
  `replace_all` is set, `read` and `request_approval`. The model calls `enter` when the
  user asked for a plan; when it thinks one is needed, it asks first. The user can also
  type `/plan`. Miso cannot tell whose idea planning was, so the asking is guidance.
- The review takes the whole terminal and renders the plan. Nothing the model receives
  may go unseen, so a block that rendering would cut shows as its source and characters
  that draw nothing show as escapes.
- The user approves, keeping the conversation or starting a clean context, or revises
  with required text, or dismisses. An approval can carry a note, which the model reads
  after the plan and which is never written to the file.
- The user can open the draft in their editor. Miso gives the terminal back for the
  editor's run and, if it succeeded, sends Refresh, which rereads the file and always
  publishes a new review. The path comes from the published review, never from the model.
- A clean-context build carries the verified plan and note with the planning Session's
  Yolo and Auto Approval settings. The new Session applies them before its first call
  and saves nothing to `miso.toml`. Auto Approval that cannot run there stays off and
  the Session says why.

**Why.** The model had to resend the whole document to change a line, and the user
read it as raw Markdown in a panel of a few rows. Ordinary `write` and `edit` on the
plan file were rejected: they need exceptions to the workspace and protected-path
rules, a block for Subagents, and approval made to wait for earlier edits.

**Consequences.**

- The new decisions break the Client protocol, so the release must raise
  `MIN_SUPPORTED`.
- Stored `start` and `update` calls stay in history and read as `WritePlan` and
  `UpdatePlan`.

## Amendment 2026-12-31: queued messages go before the review

No review opens while the user's messages wait to go to the model when the
response that asked for it ends. The request
completes with a result saying so, the model gets the messages first, and it asks
again. Otherwise the review would ask about a plan written without them, and a
clean-context build would never see them. The same holds when a restart cuts off
that response: recovery knows from the turn still streaming that no review was
presented.
