# Lasting Subagents and the Agent List

## Problem

- A Subagent does one assignment, returns one final result and is over. Neither main nor the user can
  redirect it while it works, or follow up once it has finished: main must start a new Subagent
  without the earlier context.
- Its view opens at the top of the transcript and never follows new output, so a long prompt hides the
  work.
- The Agent Rows are hard to scan: badges, assignment and activity run together, and nothing shows how
  long a Subagent has worked or how much it has written.
- Anyone who delegates work in Miso has this problem. Wanted: Subagents that work like Claude Code's.

This is the second spec promised by `docs/specs/2026-12-12-agent-rows/design.md`.

## Scope

- **In scope:** messaging running and idle Subagents, by main and by the user; several results per
  Subagent; messaging after a restart of Miso; one `subagent` tool; the aligned agent list; a Composer
  and live-following transcript in a Subagent's view; a default limit of 128.
- **Out of scope:** Subagents that start Subagents, agent swarms, a queue at the limit, and automatic
  resending after a crash.

## Terminology

- **Subagent** (changed): a lasting child Session of a Delegating Session. It is running or idle, and
  works through Assignments one at a time.
- **Assignment** (new): one piece of a Subagent's work, opened by a start or by a message to an idle
  Subagent, and ending in one Delegated Result. A message to a running Subagent joins the open
  Assignment.
- **Delegated Result** (changed): the outcome of one Assignment, so a Subagent can return many.
- **Delegated Message** (new): the record in main's transcript of a message or stop the user sent to a
  Subagent directly.
- "Subagent Run" stays an avoided term. "main" below means the root Session's agent.

## User Stories

All are must-have.

**US-1: main manages Subagents.** As a user, I want main to start, message and stop Subagents, so that
it can redirect them and build on their earlier context.
- Given a valid `start`, main gets an agent ID at once and the response arrives later.
- Given a running Subagent, when main messages it, it picks the message up at its next safe point.
- Given an idle Subagent, when main messages it, it starts a new Assignment with its earlier context.
  The call's result says which of the two happened.
- Given a running Subagent, `stop` ends its Assignment and keeps its context. Given an idle one, `stop`
  changes nothing.
- When an Assignment completes or fails, main gets one result and wakes if idle. When it is stopped,
  the result is recorded without waking main.
- Each result adds only its own Assignment's tokens and cost to main's totals.

**US-2: the user messages a Subagent.** As a user, I want to type to the Subagent I am viewing, so that
I can correct it without going through main.
- Given a viewed Subagent, the Composer shows "Message @name…" and the Subagent's label sits in its
  border.
- When I press Enter, the Subagent gets my exact text with no main model call in between, and main's
  transcript shows a `subagent` call marked as mine.
- Recording it neither interrupts nor wakes main. The Subagent's result wakes it.
- Given a refused message, my text stays in the Composer and the reason is shown.
- Each agent keeps its own unsent draft when I switch views.
- `@file` references and skills work. Session-wide commands such as `/model` and `/clear` act on the
  whole Session, not the Subagent.

**US-3: the agent list.** As a user, I want a compact list of agents, so that I can see and reach the
work in progress.
- It lists `main`, the running Subagents, and the viewed Subagent even when stopped. A stopped one goes
  when I navigate away.
- Given no Subagent rows, the whole list is hidden, including `main`.
- `●` marks the viewed agent and `○` the others. Columns are name, latest activity, then right-aligned
  elapsed time and output tokens. Activity is truncated first.
- Given an empty Composer with nothing newer to recall, Down enters the list at the viewed agent,
  showing a `❯` cursor and "↑/↓ to select".
- In the list, Up and Down switch the view, Enter or typing moves to that agent's Composer, and Esc
  returns to main.
- `/agents` still lists every Subagent.

**US-4: Subagents survive a restart.** As a user, I want to resume a Session and keep using its
Subagents.
- Given a resumed Session, none of its Subagents is running and all can be messaged. One cut off
  mid-work is interrupted, and runs again only when messaged.
- Given a crash while a message was being sent, it is never delivered twice and its text stays visible.
- A restarted Subagent keeps its model and reasoning effort, and uses the current version of its Agent
  Definition's prompt and tools.

**US-5: many at once.** As a user, I want wide review waves to run together.
- 128 Subagents may run by default. Past the limit, a start or message fails and names the limit.

**US-6: a Subagent's view looks like main.** As a user, I want to watch a Subagent as I watch main.
- The view takes the whole terminal: transcript, working line, Composer, status lines and agent list.
  Esc restores main as it was.
- It opens at the latest output and follows it. PgUp pauses following; reaching the bottom or sending a
  message resumes it.
- The prompt is the first message in the transcript. There is no separate title or key-hint row.

## Constraints

- The UI, Agent and Provider split (ADR-0008), provider calls rebuilt from the Session (ADR-0010), and
  Sessions changed only by events (ADR-0011) all hold.
- Files stay under 1000 lines, aiming for 500 (ADR-0003). `src/agent/agent_loop.rs` is at 980 and must
  not grow.
- Existing Session Logs must open without a migration.

## Context

| Concern | Existing solution | Decision | Current requirement |
|---|---|---|---|
| Steering a running Subagent | Ready User Turns work for any role; `child_action_allowed` (`src/agent/agent_loop.rs:595`) refuses them | modify | US-1, US-2 |
| Ending work | One permanent outcome: `DelegationMetadata::settle` (`src/agent/types/delegation.rs`), `ChildRun::finish` (`src/agent/agent_loop/child_run.rs`) | modify | One outcome per Assignment |
| Returning a result | `import_child_result` (`src/agent/types/session_deciders.rs`) accepts one per child and absorbs the child's whole usage | modify | Many results, usage counted once |
| Restarting | Refused by `fresh_child_assignment` (`agent_loop.rs`) and `ensure_root` (`src/agent/live_session.rs`) | new | US-1, US-4 |
| Launch settings | Resolved at launch by `AgentDefinition::resolve` (`src/agent/definitions.rs`); `Session.settings` is not saved | modify | US-4 |
| Recovery | `recover_children_in` (`live_session.rs`) settles unfinished children as interrupted and imports results | modify | US-4 |
| User's message in main | User-owned Tool Items allow only completed `read` and `skill` results, and a Ready User Turn steers | new | US-2 |
| Tools | `spawn_agent`, `stop_agent` (`src/agent/tools/subagent.rs`) | modify | One tool |
| Request routing | `route_command` (`src/agent/agent_loop/root_subagents.rs`) passes requests to a running child and keeps retries idempotent | reuse | US-2 |
| Limit | `agents.max_concurrent`, default 4 (`src/config.rs:295`), checked at launch (`src/agent/subagents.rs:509`) | modify | US-5 |
| Elapsed time and tokens | `CurrentRun::of` and `live().turn_output()` work for any Session | reuse | US-3 |
| Composer | `ComposerStore` (`src/ui/store/composer.rs`) holds one draft; submission targets the root | modify | US-2 |
| Highlight and view | One state, `inspected` (`src/ui/store/ui.rs`) | modify | Typing while viewing |
| Subagent transcript | Same renderer as main, but `Scroll` (`src/ui/realm/agents.rs`) starts at the top and never follows | modify | US-6 |

Gotchas:
- Main and each Subagent have separate logs and writers. No request changes both atomically.
- A child loop gets an empty skills list today, so skills in a Subagent's Composer need it passed in.
- `miso-etl3` and `miso-bcxj` are open bugs in the footer and prompt sizing this work changes.
- A test pins the view not following new output
  (`a_transcript_scrolled_to_the_end_does_not_follow_the_child_as_it_grows`); it must be replaced.

## Approach

**One loop per Assignment.** A Subagent is its saved Session; running means a loop is working on it. The
loop still exits when its work is done. A message to an idle Subagent starts a new loop from the saved
Session. Messaging is then the same before and after a restart, and an idle Subagent uses no slot.

## Architecture

### Agent

- **One way in.** The `subagent` tool and the user's messages both go through main's Agent loop. It
  hands the message to the running Subagent, or opens a new Assignment.
- **A message that arrives as work ends.** The ending loop refuses it. Main imports the finished result,
  then opens a new Assignment with the message. Invariant: a Subagent never starts an Assignment before
  its previous result is in main's log.
- **Messages in the Subagent.** Every message is a User Turn in the Subagent's Session. Only the first
  Assignment's prompt stays in the delegation metadata, where it is today.
- **Delegated Message.** A new Turn kind beside Delegated Result. The UI shows it as a `subagent` call
  marked as the user's. Prompt Projection sends it as a note, because providers expect tool calls to
  come from the model. It is not a User Turn, so it never steers main or starts a provider call.
- **Delivery and crashes.** Main logs the Delegated Message as sending, under a message ID that the
  Subagent's User Turn also stores, then delivers it and marks it delivered. Recovery looks for the ID
  of each sending message in the Subagent's log: found means delivered, missing means not delivered.
  Nothing is resent.
- **A refused user message.** When a message is refused before anything reaches the Subagent, its
  Delegated Message is marked not delivered.
- **Restarting.** Model and reasoning effort come from the Subagent's log. Prompt and tools come from
  the current Agent Definition, and Mode and instructions from main's current ones. If the definition
  no longer exists, the message is refused.

### UI

- **List focus** is separate from the Viewed Agent, and typed so that the list cannot have the keys
  while it is hidden. The Screen derives who has the keys from it.
- **Composer.** The existing component is reused. `ComposerStore` keeps a draft per Session, and
  submission goes to the Viewed Agent. Composer History stays with main.
- **View.** The scroll is either following or held at a row. The working line is main's Activity Row
  fed with the Subagent's Session.
- **Layout.** A prompt is sized before the agent list, and replaces the Composer in a Subagent's view as
  it does in main's. This fixes `miso-etl3` and `miso-bcxj`.

### Modules that grow

| Module | Lines now | Gains |
|---|---|---|
| `src/agent/subagents.rs` | 832 | Nothing net: launch moves out, restarting is a new module |
| `src/agent/agent_loop.rs` | 980 | Nothing net: the refusal check changes |
| `src/agent/agent_loop/root_subagents.rs` | 584 | Delivery and restart after import |
| `src/agent/types/delegation.rs`, `session_deciders.rs` | – | Assignments, Delegated Message |
| `src/ui/store/composer.rs` | 174 | Drafts per Session |
| `src/ui/store/screen.rs` | 218 | List focus |
| `src/ui/views/agent_rows.rs` | 450 | Nothing net: columns go in a new file |
| `src/ui/realm/layout.rs` | 396 | Composer and working line in a Subagent's view |

### Seams and tests

- **Agent loop with a fake provider:** steer, restart, stop, limit, message at exit, wake rules, and
  usage counted once over several Assignments.
- **Reopening saved Sessions:** old logs, a missing definition, and a crash after each write of a
  message.
- **Drawn frames:** columns at several widths, the hidden list, key flow, drafts, following output, and
  a prompt on a short terminal.

## API Design

### The `subagent` tool

Root-only. Arguments are parsed once into an enum of the three actions, and inputs that do not belong
to the action are refused.

| Action | Inputs | Returns |
|---|---|---|
| `start` | `agent` (default `general`), `description`, `prompt` | `agent_id`, `agent` |
| `message` | `agent_id`, `prompt` | `agent_id`, `status`: `steered` or `started` |
| `stop` | `agent_id` | `agent_id`, `status`: `stopping` or `idle` |

`spawn_agent` and `stop_agent` are removed. Calls to them in saved Sessions still render.

### From the UI

No new request. The Composer sends `SubmitComposer` addressed to the Subagent's Session. A Session-wide
command sent this way is applied to main. New Rejections: the limit is reached, and the Agent
Definition is missing.

### Config

`agents.max_concurrent` defaults to 128. A configured value is kept.

## Data Model

- **Subagent log:** optional model and reasoning effort, the Assignment number (default 0), usage when
  the Assignment began, and an event that opens an Assignment. A User Turn can carry a message ID.
- **Delegated Result:** the Assignment number (default 0). Import dedupes on Subagent and number, and
  absorbs only the usage since that Assignment began.
- **Delegated Message:** ID, Subagent, name, color, label, whether it is a message (with text) or a
  stop, and its delivery state: sending, delivered or not delivered.
- **Compatibility:** no migration. A Subagent saved before this change has no model, so it uses main's
  current one.

## Trade-offs

- **Rejected: keep the loop alive between messages.** It avoids the handover as work ends, but messaging
  after a restart would still need the reload path, giving two ways to wake a Subagent.
- **Rejected: separate guide and resume tools.** A Subagent can finish just before a guide call arrives,
  which would then fail.
- **Rejected: relaying the user's text through main's model.** It is slower, costs a call, and main
  could reword it.
- An older Miso cannot open a Session that contains the new entries.
- Every completed or failed result costs a main model call, even in a long exchange between the user
  and a Subagent. Chosen so that main always reacts.
- 128 Subagents can hit provider rate limits, raise cost quickly, or edit the same files at once. The
  setting is the only guard.

## Documents to Update with the Code

- A new ADR: Subagents are lasting Sessions with one loop per Assignment.
- `src/agent/CONTEXT.md`, `src/ui/CONTEXT.md`, `docs/usage.md`, the tool list in ADR-0007, and the
  miso-development skill references.

## Open Questions

None.
