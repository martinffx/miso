# Composer Submission and Command Pickers

## Problem

The Composer is where the user assembles an instruction. Today the slash picker executes a selected built-in immediately, while selecting a Skill only inserts editable text. The UI also parses submitted built-ins and Skills before the Agent receives the input. This makes picker selection and submission mean different things depending on the chosen row, and places command interpretation outside the Agent that owns the Session.

The agreed interaction is two steps: a picker edits the Composer; a later Composer submission asks the Agent to interpret the exact submitted text. An `@` selection follows the same editing rule. A submitted `@name` remains part of the user's instruction for model-mediated delegation; it does not directly launch a child.

## Scope

**In scope**

- Preview the highlighted slash command in the Composer while browsing; restore the original draft on cancellation.
- Picker Enter depends on the row. A built-in is submitted immediately as `/name` (the draft the user already had is restored and never sent). A Skill row commits `/name ` as editable Composer text, and an unmatched query commits `/query`; neither submits.
- Backspace on an empty slash query dismisses the picker like Escape.
- Show the Help Menu and the Model, Theme, Mode and Agents pickers as Modals that hide the Composer.
- Preserve the current `@` picker behavior: selecting an Agent Definition inserts `@name`, and selecting a file inserts `@path`, for further editing before Composer submission.
- Send raw Composer text with a submission ID to the Agent. The Agent recognizes built-ins and user-invocable Skills before deciding whether to create a User Turn.
- Correlate Agent acceptance or failure with the submitted draft. Clear only the accepted matching draft; keep failed input available for correction.
- Keep current built-ins, secondary pickers, Skill arguments, file-reference preparation, and unknown slash fallback.

**Out of scope**

- Composer input history, Up/Down recall, Ctrl+R reverse search, and persistence of raw inputs. These need a separate design because Composer inputs are not equivalent to Session Turns.
- A direct child-launch command, `/agent` command, or direct-launch meaning for `@name`.
- New Session Record fields, a command transcript, or a durable command history.
- Changes to model-requested `skill` and `spawn_agent` tools.

## User Stories

**US-1: Choose a command — must.** Given the slash picker is open, moving through rows previews each `/command` in the Composer. Enter on a built-in submits it at once (built-ins take no arguments); the draft that existed before the picker opened is restored and not sent. Enter on a Skill commits `/name ` and returns editing focus, and no Agent command is sent until a later Composer Enter. A query with no matching row remains editable as `/query` when selected. Escape, or Backspace on an empty query, restores the draft that existed before the picker opened.

**US-1b: Modals own the screen — must.** While the Help Menu or a Model, Theme, Mode or Agents picker is open, the Composer is hidden and the Modal shows a title with `Esc to close`. Esc closes any Modal; Help also closes on `q`, `?` and Enter. The draft returns untouched.

**US-2: Compose with `@` references — must.** Given the file and Agent Definition picker is open, selecting a row inserts its `@` reference in the Composer. The user can add ordinary instructions around it and submit once. Submitted `@name` follows the existing model-mediated delegation path; `@path` follows existing file-reference preparation rules.

**US-3: Submit commands through the Agent — must.** Given the user submits a built-in, the Agent recognizes it and produces the existing behavior without creating a User Turn. `/help`, `/model`, `/theme`, `/mode`, and `/agents` request their UI pickers; `/clear` starts a fresh Session; `/quit` and `/exit` shut down cleanly. `/agents` lists existing child runs for inspection.

**US-4: Invoke Skills with arguments — must.** Given a user-invocable Skill, submitting `/name arguments` requests that Skill with the original arguments and text. A Skill whose name collides with a built-in uses `/skill:name`. A blocked or non-user-invocable Skill fails with the draft intact. Unknown slash text remains an ordinary user instruction.

**US-5: Recover from submission failure — must.** Given an Agent rejection, closed command channel, or persistence failure, the Composer keeps the text. A late acceptance or failure for another submission ID cannot clear the current draft. Ordinary user input is accepted only after the existing durable boundary succeeds.

## Constraints and Domain Language

- A **Composer draft** is editable UI input. It is not a Session Turn or Prompt Projection item.
- A **Composer submission** is one exact raw text value and a correlation ID sent to the Agent.
- A **User Turn** is created only when submitted text resolves to ordinary user input or an explicit Skill request. Existing User Turn preparation handles Skills and File References.
- A **Subagent Run** is a child Session launched through the Agent's existing delegation tools. An `@name` mention alone is not a launch request.
- The UI remains the owner of rendering and local picker state. The Agent owns submitted command interpretation and Session changes. The startup Skill Catalog is shared without making the UI authoritative for invocation.
- Follow accepted [ADR-0003](../../adr/0003-type-driven-simplification-and-file-size.md): parse submitted text once at the Agent boundary, encode correlated picker and pending-submission state in types, and test component behavior through public inputs and outputs.
- No durable schema or migration is required for this change.

## Current Code and Research

| Concern | Existing solution | Decision | Current requirement |
|---|---|---|---|
| Composer Enter | `src/ui/realm/components/composer.rs` emits `UiMsg::SubmitComposer(text)` | reuse | Preserve one explicit submit action |
| Cursor-aware editing | `src/ui/realm/components/composer/cursor.rs` tracks cursor hints because the TextArea does not expose a stable offset | modify | Preview and restore at the slash trigger without moving a suffix or losing the cursor |
| Slash parsing and catalog | `src/ui/realm/slash/{parser,registry,dispatch}.rs` | modify | Agent must resolve the same built-ins and Skills shown by the picker |
| Picker input | `src/ui/realm/model.rs` stores query and selected row; built-ins dispatch on selection | modify | Preview and commit text without execution |
| `@` insertion | Composer replaces the active `@` token on selection | reuse | Keep `@name` and `@path` editable |
| Submission protocol | `Command::Enqueue` carries a UI-prepared `UserMessage`; `SubmissionAccepted` and `SubmissionFailed` carry IDs | modify | Carry raw text and return correlated results |
| Session acceptance | `enqueue_user_message` persists before acceptance in `src/agent/loop_task.rs` | reuse | Preserve durable ordinary-input boundary |
| Skill preparation | User Turn preparation loads the requested Skill before inference | reuse | Preserve Skill arguments, flags, and recovery |
| Child inspection | `/agents` opens the existing child-run picker | reuse | List existing runs without direct launch |
| Domain transitions | `src/agent/types/` now separates User Turns, Assistant Turns, Tool Items, and delegation; `src/agent/loop_task.rs` uses typed loop states | reuse | Keep command parsing outside durable Session transitions |

The previous slash-command design placed dispatch in `Model::submit_composer`; that choice predates the current Skill and Subagent Run features. Main now includes the type-driven simplification ADR, split Agent domain modules, and a dedicated Composer cursor module. The current loop handles input in idle, startup, and streaming phases, so the raw submission resolver must feed the same handling in each phase without re-queueing onto the command channel and changing order.

## Approaches Considered

**A. Keep the current UI parser and change only picker selection.** Smallest initial diff, but the Agent would still receive UI-prepared `UserMessage`s and built-ins would still bypass the Agent. It does not satisfy the agreed ownership rule. Complexity: low.

**B. Make picker selection an edit and resolve raw submissions at the Agent boundary. Recommended.** Reuse the current parser, registry, Skill Catalog, and User Turn preparation; move only submitted-command decisions to the Agent. The UI receives typed effects for local picker display. This meets the two-step interaction and retains the existing Session model. Complexity: medium.

**C. Build a general command service and durable command log.** Could support future commands, but introduces state and abstractions with no present user story. Complexity: high.

## Architecture

1. **Composer and picker.** Opening the slash picker creates a `CommandPicker` state that owns the captured draft and cursor position together with the query and selection; those values cannot drift as separate optional fields. Browsing previews the highlighted command using a reversible replacement at the slash trigger. Escape restores the captured draft and cursor. Selection of a Skill row commits `/name ` (or an unmatched `/query`) at that position, preserves any surrounding text, closes the picker, and returns focus to the Composer. Selection of a built-in row restores the captured draft and submits `/name` through the same boundary as Composer Enter, tagged as a picker submission so acceptance leaves the restored draft alone. Backspace on an empty query cancels like Escape. Reuse the cursor module's editing mechanics. Browsing is UI state and sends no Agent command. The Help Menu and the Model, Theme, Mode and Agents pickers are Modals, a separate `ActivePicker` variant: the Composer is not rendered while one is open, and it gets the draft back unchanged on close. Skill argument hints remain display hints; they are not inserted as arguments.
2. **UI submission boundary.** `Model::submit_composer` may check input size for immediate feedback, then sends `{submission_id, text}` unchanged. An `AwaitingSubmission` state holds the ID and its source (Composer text to clear on acceptance, or a picker built-in that clears nothing) as one value and controls Composer locking. The UI no longer calls built-in dispatch or Skill resolution to decide submission behavior. It may still use the catalog to show completion and argument hints.
3. **Agent resolution.** At the Agent input boundary, parse size and slash syntax once into `Result<ResolvedSubmission, SubmissionError>`. `ResolvedSubmission` has valid variants for ordinary or Skill-bearing `UserMessage` input and for a typed built-in action; callers do not re-parse a string or inspect command names. The resolver uses the existing built-in registry, then the startup Skill Catalog. Built-ins take priority over same-name Skills; `/skill:name` explicitly selects the Skill. Known blocked or disabled Skills fail before Session mutation. Unknown slash commands become ordinary user input. A valid Skill produces a structured `SkillRequest` and retains the raw content for User Turn preparation.
4. **Agent execution.** One resolution path is used from idle, startup, and streaming command handling. Ordinary input enters the existing persistence and preparation path. `/clear` uses the existing new-Session transition; `/quit` is acknowledged at once like a picker; the UI then exits and the parent process sends `Shutdown`, which runs the graceful shutdown. UI-only built-ins return typed picker effects after Agent acceptance. Secondary picker selections keep their current behavior (`SetModel`, `SetMode`, local Theme application, child inspection).
5. **UI result handling.** A matching accepted result unlocks and clears the exact submitted draft, then applies any typed UI effect. A failed result unlocks and shows the error without clearing. An unrelated result changes neither. For `/clear`, success is reported after the new Session transition and snapshot are established. For quit, acceptance only means the Agent recognised it: the UI exits, and the parent process owns shutdown, persistence errors and the join, so the user is never held in the TUI waiting on the Agent.

## Protocol and Data Model

- Replace the UI-facing prepared `Command::Enqueue { submission_id, message }` path with `Command::SubmitComposer { submission_id, text }`. Internal preparation may still use `UserMessage`; it is built by the Agent after parsing.
- Keep `SubmissionFailed { submission_id, error }`. Correlated acceptance carries an `AcceptedSubmission` enum: `UserTurn` or `Builtin(Builtin)`. `Builtin` and `UiPicker` live in `protocol.rs` and identify picker requests, new Session, and exit as distinct valid outcomes, without an `Option` effect whose meaning depends on another field; the resolver returns the same type, so the UI depends only on the protocol. `SubmissionError` also lives there and travels as `AgentError::Submission`, so the UI can tell Blank from the rest. A built-in takes no arguments: `/clear the cache` fails with `BuiltinTakesNoArguments` and the Composer keeps the text. The Agent is the only authority on input validity; the Composer pre-filters blank and oversized text only for instant feedback, so the Model has no `Blank` special case. `Command::NewSession` is removed: `/clear` is the only way to replace a Session. Once the Agent has disconnected, the UI honours `/quit` locally.
- Continue using `SessionEvent` root ownership when forwarding Agent results; a Session switch must not cause the UI to drop its matching `/clear` acceptance.
- Store no raw Composer input in `Session` unless it becomes a User Item. A command that only opens a picker creates no User Turn or Tool Item.

## Edge Cases and Validation

- Built-in aliases, exact matching, leading-space behavior, `/skill:name`, Skill arguments, disabled and blocked Skills, and unknown slash text follow the current parser and catalog rules.
- Pasted text is never auto-executed by a picker. A slash in a path or ordinary text does not trigger command handling.
- Browsing and cancellation restore the draft even with a suffix, multiline text, or cursor at the beginning. File and Agent Definition picker replacement keeps its current cursor-aware behavior.
- Picker selection and `@` insertion produce no Agent traffic. Only Composer Enter creates a submission.
- Use component tests that send commands to the Agent and inspect events and persisted Session Records, or send keys/events to the UI and inspect rendered frames and outbound commands. Cover idle, startup, and streaming resolution; acceptance and failure ordering; `/clear` Session switch; quit shutdown; ordinary input durability; preview, Escape, commit, stale IDs, failed drafts, and `@` references. Pure parser/value-type tests may call their public functions directly. Avoid tests that assert on private fields or test-only counters.
- Run formatting, focused UI and Agent tests, the full test suite, and strict Clippy before implementation handoff.

## Trade-offs and Follow-up

This design reuses the existing command registry and User Turn preparation instead of introducing a command framework. The Agent needs access to the startup Skill Catalog and command metadata; move the parser and registry to a shared Agent-facing module or another dependency-neutral module so the Agent does not depend on UI internals.

Keep resolver, picker editing, and Agent execution as separate responsibilities. The ADR's roughly 800-line guideline is a signal to inspect a module's state machine, not a reason to split files by line count or refactor unrelated code.

Composer history needs its own design and storage boundary. Session Turns cannot reconstruct what the user entered: built-ins create no Turn, and User Turn preparation can add Tool Items or combine steering inputs. That follow-up should define session-scoped raw-input persistence, Up/Down recall, Ctrl+R reverse search, draft restoration, and retention independently of this protocol change.

## Open Questions

None for this scope.
