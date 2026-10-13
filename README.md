# Miso

Miso is an early work-in-progress terminal coding-agent interface written in Rust.

## Status

Miso is still under active development. The documented commands below are limited to behavior that is backed by the current codebase.

## Current Commands

```bash
cargo run
cargo run -- --continue
cargo run -- --resume <session-id>
cargo run -- auth openai
cargo run -- auth openrouter
cargo test
```

Plain `cargo run` starts a new session. `cargo run -- --continue` opens the most
recently updated session in the current project.
`cargo run -- --resume <session-id>` opens one exact full-UUID session in the
current project.

## Development

Run `make` or `make help` to see commands generated from the Makefile's `##` comments:

```sh
make test       # Run all tests
make lint       # Check formatting and run strict Clippy
make fmt        # Fix formatting
make run        # Start Miso
make build      # Build Miso for production
make build-dev  # Build Miso for local development
```

## Configuration

Miso reads configuration from `$XDG_CONFIG_HOME/miso/miso.toml` when `XDG_CONFIG_HOME` is set. Otherwise it falls back to `~/.config/miso/miso.toml`.

Session records are stored under the same config-home tree:

- `$XDG_CONFIG_HOME/miso/sessions/{project-key}/{session-id}.json`
- `~/.config/miso/sessions/{project-key}/{session-id}.json`

Sessions are scoped by project, not by worktree path. Linked worktrees of the same repository share the same project session namespace.

Example:

```toml
provider = "openai_oauth"
model = "openai/gpt-6.1-sol"
mode = "code"
theme = "catppuccin"
log_level = "info"
file_reference_git_timeout_ms = 2000

[tools.limits]
arguments_bytes = 1048576
calls_per_turn = 32
concurrent_tools = 128
edit_source_bytes = 10485760
edit_result_bytes = 10485760
skill_source_bytes = 51200
materialization_output_bytes = 262144
read_source_bytes = 10485760
read_output_bytes = 51200
read_lines = 2000
read_line_chars = 2000
write_content_bytes = 1048576
shell_command_bytes = 4096
shell_default_timeout_ms = 120000
shell_max_timeout_ms = 600000
shell_drain_timeout_ms = 2000
shell_output_bytes = 4096
shell_live_output_bytes = 2048
shell_live_output_lines = 10
progress_queue_capacity = 16
progress_text_bytes = 2048
progress_data_bytes = 16384
scheduler_signal_capacity = 32
projection_tool_output_chars = 24000

[agents]
max_concurrent = 4
```

Environment variables can override supported scalar settings:

- `MISO_PROVIDER`
- `MISO_MODEL`
- `MISO_THEME`
- `MISO_LOG_LEVEL`
- `MISO_REASONING_EFFORT`

`file_reference_git_timeout_ms` limits the background `git status` used to rank File References. It defaults to `2000`; if Git does not finish in time, File References remain available without Git-change ranking.

`tools.limits` bounds tool workloads. All values must be positive; omitted values
use the defaults shown above. The default shell timeout must not exceed its
maximum. Byte limits count bytes; `read_line_chars` and
`projection_tool_output_chars` count Unicode characters.
`projection_tool_output_chars` caps how much of a delegated child result is
projected into the parent prompt; native tool results retain their full
accepted output. A `projection_tool_input_chars` key left in an existing config
is ignored.

`concurrent_tools` is the shared execution limit across the root and children
for delegation, file tools, shell, skill loads, and user-requested `@path` reads.
Approval and admission waits consume no execution slots. Explicit skill loads and `@path` reads share the `calls_per_turn` and
`materialization_output_bytes` preparation budgets. A preparation failure rejects
the whole submission before inference and restores its text.

## Subagents

Ask the assistant to delegate independent work, or mention a definition with
`@general` or `@reviewer`. The assistant formulates each assignment and launches
it with `spawn_agent`; mentioning a name does not launch work directly. Children
share the workspace and can change files, so assign independent work. Same-file
mutations are serialized, but this does not prevent logically conflicting edits.

`agents.max_concurrent` defaults to `4` children, excluding the root. The limit
must be positive; further launches fail instead of queueing. The shared tool
limit defaults to `128`, separately from the `32` calls allowed per turn.

The built-in `general` inherits the current provider, model, reasoning effort,
Mode, allowed tools, and loaded AGENTS instructions. Each child starts with fresh
context and one assignment, without the root's conversation history. Children
cannot launch other children, use the interactive `question` tool, or receive
follow-up assignments.

Custom definitions are Markdown files loaded once at startup from `agents/`
beside the resolved `miso.toml`, then `.miso/agents/` in the workspace root.
Workspace definitions take precedence; either location can override `general`.
Invalid files are diagnosed and skipped without hiding a valid earlier definition.
Definitions use YAML frontmatter followed by Markdown instructions. For example,
`reviewer.md` can contain:

```markdown
---
name: Reviewer
description: Review code for correctness
color: purple
tools: [read]
---
Review the assignment for concrete correctness problems. Explain each finding.
```

Optional `name` supplies the identity used for mentions, spawning, and display;
otherwise the filename supplies it. Names preserve case (`@Reviewer` above).
Optional `color` accepts `red`, `blue`, `green`, `yellow`, `purple`, `orange`,
`pink`, or `cyan`. Without it, Miso selects a stable theme color from the name,
consistent across runs. Agent definitions and skills share the YAML parser but
have separate schemas. TOML agent frontmatter (`+++`) is no longer supported;
application configuration remains TOML.

`description` and a nonempty prompt body are required. Optional `provider`,
`model`, `reasoning_effort`, and `tools` fields override inherited settings;
overriding `provider` also requires `model`. Provider values use the same names
as `miso.toml`. A custom prompt replaces the Mode prompt while retaining loaded
AGENTS instructions and Plan Mode restrictions. Tool allowlists only narrow the
root's permissions. Later root setting changes do not affect a running child.

Known agent names appear before files in the `@` picker. Exact `@Reviewer`
references the example agent; use `@./Reviewer` to read a file with the same name. This
also applies to typed and pasted references.

Running children appear in the main viewport above the Composer. Each block shows
a pulsing dot, the agent name on a colored background, its assignment, and up to
three recent transcript lines. Blocks use at most half the available area above
the Composer; tails shrink before additional agents collapse into a count.
Foreground means visible here; all children run asynchronously.

Open `/agents`, or press Down with an empty unlocked Composer, to choose a child.
Space toggles the selected running child's viewport visibility without affecting
execution. Use Up/Down and Enter to open its transcript, Left/Right to switch siblings, and
Esc to return to the root. Child inspection has no Composer and does not switch
the active Session. Ctrl+C in a child view stops that child. Root output continues
while inspecting and appears once on return. Approval requests identify their
owner, queue when necessary, and still require decisions plus explicit execution.

Terminal results appear once as compact blocks with an outcome and up to three
final-result lines, including for hidden children. Completed dots are green,
failed dots red, and canceled or interrupted dots muted; the name keeps its
identity color. Full results remain available to the assistant and in the child
inspector. Live activity tails do not enter terminal scrollback.

Natural completion and failure deliver a Delegated Result to the root. An idle
root continues automatically; a busy root receives the result at its next safe
model-call boundary. Completion means the run ended normally, not that its
assignment succeeded. Failed, canceled, and interrupted runs retain any
incomplete response with that outcome. `stop_agent` requests cancellation and
returns immediately; cleanup can still be in progress. Cancellation does not undo
file changes. Root cancellation stops all its children and suppresses automatic
continuation; recorded results remain available for the next explicit prompt.
Starting or switching Sessions and exiting also stop outgoing children.

Child transcripts remain inspectable after completion or restart. Recovery marks
unfinished children interrupted and reconciles terminal results without duplicate
delivery. It never restarts a child. Children are excluded from root Session
listing, `--continue`, and `--resume`; further work needs a new assignment.

## Prompt Modes

Modes choose the Prompt used as System Context for future provider calls. The active Mode is runtime state; it is not stored in Session records.

Built-in Modes:

- `code` - coding-oriented behavior, used by default
- `plan` - planning-only behavior

You can set the startup Mode in `miso.toml`:

```toml
mode = "plan"
```

Custom Modes come from Markdown files under the config root's `prompts/` directory. The filename stem is the Mode id, and the first Markdown H1 is the picker label. If there is no H1, Miso uses the Mode id as the label.

Example:

```toml
mode = "review"
```

With the default config location, that example loads `~/.config/miso/prompts/review.md`:

```markdown
# Review

Review the code for correctness, maintainability, and missing tests.
```

In the UI, use `/mode` to open the Mode picker. Use `Shift-Tab` to cycle to the next Mode without opening the picker.

## Instruction Files

Miso automatically loads supported Instruction Files once at startup and appends them to the active Mode Prompt when building provider-facing System Context. Instruction Files are runtime context only; they are not stored as Session Turns or written into Session records.

Miso supports `AGENTS.md`.

Global Instruction Files live directly beside `miso.toml` in the Miso config root. With the default config location, Miso checks:

- `~/.config/miso/AGENTS.md`

Project Instruction Files are discovered from the current working directory at startup. Miso includes Git repository-root files, then the nearest ancestor files when they are different from the repository root.

System Context order is deterministic:

1. Active Mode Prompt
2. Global Instruction Files
3. Git repository-root Instruction Files
4. Nearest local Instruction Files

## Agent Skills

Skills are instruction packages with a `SKILL.md` file. Miso discovers direct
packages in `~/.agents/skills/` and in project `.agents/skills/` directories from
the Git worktree root down to the launch directory. Outside Git, it searches the
launch directory for project skills. Symlinked package directories are supported;
nested packages are not searched recursively.

For example, create `.agents/skills/review/SKILL.md`:

```markdown
---
name: review
description: Review code for correctness and missing tests.
user-invocable: true
disable-model-invocation: false
argument-hint: <path or review focus>
---
Read the relevant code and tests. Report concrete defects with file references.
```

The required `name` must match the package directory: 1–64 lowercase letters,
digits, or hyphens, without leading, trailing, or consecutive hyphens. The required
`description` must be nonblank and at most 1,024 characters. The invocation flags
shown above are their defaults; `argument-hint` is optional display text. Other
frontmatter fields have no runtime effect.

Nearest project definitions override ancestor and global definitions of the same
name. An invalid winning package blocks that name instead of falling back to
another definition. Startup diagnostics appear in the UI and logs.

Invoke `/review arguments` or `/skill:review arguments`. Slash completion shows
eligible skills, their descriptions, and argument hints; selecting one fills the
Composer for editing before submission. Built-in commands keep their meaning, so
use the qualified `/skill:name` form for collisions. The model can also request
eligible skills through the `skill` tool.

- `user-invocable: false` disables slash invocation.
- `disable-model-invocation: true` hides the skill from the model catalog and
  rejects model-requested loads.
- Setting both flags this way disables both invocation paths.

Arguments remain plain text; Miso does not interpolate them into instructions or
execute them as shell commands. File references in an explicit submission, such
as `/review @src/lib.rs`, are prepared along with the skill before inference.
Failed explicit preparation restores the whole input. A failed model-requested
load returns an ordinary tool error so the Agent can continue.

The loader returns the Markdown body without frontmatter, along with the name,
arguments, and canonical package directory. Supporting resources can be read
through ordinary bounded `read` calls using paths resolved against that directory,
including global resources and reads in Plan Mode. Relative `read` paths remain
workspace-relative. Skills do not change the current Mode or grant write, edit,
or shell permissions. Invocation flags do not make package files confidential.

Each accepted invocation stores its full result in the Session. Repeated unchanged
bodies are replaced with references in model context while calls and arguments
remain visible. Resuming a Session replays stored instructions even if the package
has changed or disappeared. Compact receipts show the skill, arguments, and source.

The catalog is fixed at startup: restart Miso after adding or renaming a package,
changing metadata or invocation flags, or repairing a blocked package. Each new
invocation reads the current body, so body-only edits need no restart. The
`tools.limits.skill_source_bytes` setting bounds the complete source file (50 KiB
by default); oversized instructions are rejected rather than truncated. The
configuration example above lists the shared tool and preparation limits.

## Providers

Current provider profiles:

- `openai_oauth`
- `openai_api_key`
- `openrouter`

Credential setup:

- `cargo run -- auth openai` stores OpenAI OAuth credentials
- `cargo run -- auth openrouter` stores an OpenRouter API key
- `OPENAI_API_KEY` can be used for the `openai_api_key` provider profile
- `OPENROUTER_API_KEY` can be used for the `openrouter` provider profile

## Workspace Tools

Miso advertises these native tools to supported Providers:

| Group | Tool | Purpose | Modes |
| --- | --- | --- | --- |
| Workspace | `read` | Read bounded UTF-8 text from a file. | All |
| Workspace | `write` | Create or atomically replace a text file. | Code and custom |
| Workspace | `edit` | Replace one exact text match, or all matches when requested. | Code and custom |
| Workspace | `shell` | Run a shell command after approval. | Code and custom |
| Session | `skill` | Load a skill's instructions with arguments. | All |
| Session | `todo` | Replace or clear the Session's checklist. | All |
| Session | `question` | Ask the user a structured question. | All |

“All” includes Plan, Code, and custom Modes.

File tools and the file picker use the Workspace Root: the Git worktree
root, or the canonical launch directory outside Git. File tool paths that escape
it, including traversal and symlink escapes, are rejected. Shell commands are
unsandboxed and can access paths outside this root.

Tool calls and outputs are retained in the Session and Miso automatically
continues the Assistant Turn after requested tools settle.

One registry supplies both Provider definitions and executable implementations.
File tools register in `read`, `write`, `edit` order, followed by `shell`, `skill`,
`todo`, and `question`. The root also registers `spawn_agent` and `stop_agent`;
children cannot delegate or use `question`.
Ready calls can run while other calls await approval. Calls do not execute in
Provider order: a later ready mutation can pass an earlier approval-blocked one.
Mutations to the same resolved target never run simultaneously. User-requested
reads have priority for available capacity, without preempting running work.
Both `@path` references and model-requested reads use the same registered reader
and read fresh contents with a source hash.

Tool authors implement `Tool::definition` and one async `Tool::execute` method,
then register an implementation with `ToolRegistry::register` or an ordered
collection with `register_all`. Bulk registration rejects duplicate names and
invalid schemas atomically. Implementations receive their dependencies at
construction, validate and resolve arguments locally, then await
`ToolContext::permission` before any requested action. The gate waits for any
approval, scheduler admission, and the Agent's durable execution checkpoint.
Tools return a common result and may report bounded ephemeral progress.

Every session record carries a top-level `format: "miso-session-v3"` marker.
Miso is pre-v1, so session files from earlier versions (no marker, or an
unsupported one) are deliberately not migrated, rewritten, or deleted. `--continue`
skips unreadable root files with a logged warning and resumes the newest readable
one; if none are readable it reports how many sessions from an older Miso are not
supported. `--resume <id>` on such a file fails with a "written by an older miso,
not migrated" error. Delegated (child) session files with an unsupported format
are skipped; genuinely corrupt files still fail loading. A record's `kind` is
`Root` or `Delegated`, so a child record cannot load as a root. Valid results replay even when their implementation is no longer
registered. Recovery cancels unstarted calls and interrupts running calls without
rerunning them or restoring execution authority.

The `shell` tool runs a canonicalized command once from the Workspace Root: the
Git worktree root, or the canonical launch directory outside Git. Miso resolves a
non-empty `$SHELL`, defaulting to `/bin/sh` only before approval when `$SHELL` is
unset or empty. If that interpreter cannot start, the call fails without trying a
different interpreter. Miso supports Unix targets only.

Every shell call requires explicit review and approval of the complete command,
timeout, Workspace Root, and resolved interpreter. Approved commands run
unsandboxed with Miso's full inherited environment and OS authority. Running cards
show a bounded, ephemeral output tail; settled results are retained in the Session
for Provider continuation, while the UI keeps only a concise settled summary.
The authority warning remains visible throughout the first approval batch.
Cancellation interrupts the whole approval batch. Tokio and process-wrap manage
each command's process group, with immediate best-effort termination on completion,
timeout, cancellation, or task drop. Cleanup failures are logged separately and
do not replace completed output or exit status. Detached descendants, OS-denied
signals, and abrupt Miso termination can prevent cleanup. Literal command tabs are
shown as spaces in the approval terminal, as indicated by its label; execution
still receives the canonical command unchanged. Non-UTF-8 Unix shell and workspace
paths are shown as reversible `unix-bytes:` hexadecimal values.
Literal UTF-8 paths beginning with a reserved encoding tag are escaped as
`utf8-bytes:` so distinct paths never share approval text.

Tools do not list directories or support binary files, images, PDFs, fuzzy edits,
undo, or file watching. File-tool mutations execute without interactive approval.
A crash after a mutation commits but before its result is persisted can leave the
Session showing a cancelled tool even though the file changed. A write cancelled
before commit does not create or replace its target, but parent directories created
while preparing the write may remain.

## Shell Permission Rules

A shell command skips the approval prompt when every command in it (split on `|`, `&&`, `||`, `;`)
matches a rule. Rules come from three sources: built-in Defaults (`ls`, `pwd`, `cat`, `head`,
`tail`, `wc`, `grep`, `which`, `echo`, `git status`, `git branch`), `[permissions] shell` in
`miso.toml`, and Session rules added with "approve and don't ask again" (`R`) or `/permissions`.

```toml
[permissions]
shell = ["cargo test *", "npm run *"]
# Extra directories the agent may read, never write (absolute or "~/...").
read_roots = ["~/code/other-repo"]
```

A rule is whitespace-separated words with an optional trailing `*` (any further arguments).
"Approve and don't ask again" adds the exact command you were shown (for example `cargo test
--lib`), never a wildcard; add a pattern such as `cargo test *` in `miso.toml` or `/permissions`.
A rule or `read_roots` entry that no longer parses or exists is skipped with a warning in
`miso.log` instead of stopping miso. `git status` is a Default although git can run hooks from
the repository's own config, which the write and edit tools can change; see ADR-0005.
A command that cannot be read fully, or that names a path outside the workspace, always prompts
whatever rules exist. Read-only workspaces are reachable without a prompt only by the file-reading
Defaults. This is a convenience filter that prevents mistakes, not a sandbox; see
`docs/adr/0004-shell-permission-rules.md` and `docs/adr/0005-workspace-boundary-guard.md`.

## Session Checklist

The Agent uses `todo` to replace or clear a Session's checklist without approval,
including in Plan Mode. Ask the Agent to revise it through conversation. Each
item has a description and one status: `todo`, `in_progress`, or `done`. A list
holds at most 20 items, including completed items; each description holds at most
1,000 Unicode characters. Only one item can be `in_progress`.

The checklist above the Composer shows completed/total progress and up to five
items: active work first, then pending work, then completed work if room remains.
Long descriptions are shortened for display, and the header counts hidden items.
Press **Ctrl+T** to show the full list in saved order, with wrapped descriptions.
**Page Up/Page Down** page through it. The Composer keeps focus, draft, and cursor;
typing, paste, arrow keys, and Esc keep their usual behavior. Ctrl+T returns to
the focus view. Checklist shortcuts are inactive while a question, approval, or
picker has focus. Both views shrink to fit the terminal.

Continue and resume restore the checklist; new Sessions start empty. Session
changes, clearing, and approval reset the display to the focus view. Replacements
reset paging, while unrelated streaming updates preserve it. Completed items
remain until the Agent replaces or clears the list. The UI is read-only.

Successful updates are saved with their Tool results before becoming visible.
Failed, cancelled, and interrupted calls preserve the previous list. A completed
result awaiting settlement still commits to its original Session during
interruption or Session switching. Every Provider request includes the current
checklist, including empty state after clearing.

## Input limits

Main prompts and question notes share a 32,000-character limit, including spaces
and newlines. An edit or paste that would exceed the limit is rejected in full;
the existing draft and cursor stay unchanged and an error appears in the editor.
Referenced file contents are separate from this limit. Oversized drafts restored
from older sessions remain editable, but must be shortened before submission.

## Questions

The assistant can use the `question` tool in every Mode, including Plan Mode, to
ask several single-choice questions within the current Assistant Turn. The panel
shows one question at a time, preserves your Composer draft, and takes focus ahead
of shell approval. Session history stays visible. Concurrent question calls appear
one after another; other tools can continue when execution capacity is available.

Choose a suggested option or **None of the above**. Press Tab to attach a note,
including an alternative answer. Each option keeps its own note. Notes are plain
text: slash commands and `@path` references are not interpreted.

Enter records the current choice and advances. On the last question, Enter submits
all recorded answers. Highlighting an option alone does not record it. You can
revisit questions without losing drafts; changing a recorded choice or note
requires Enter to confirm it again. If any questions remain unconfirmed, Miso asks
before submitting them as skipped, without their draft contents.

| Action | Keys |
|--------|------|
| Previous/next choice | Up/Down, `k`/`j`, Ctrl-P/Ctrl-N |
| Previous/next question | Left/Right, `h`/`l`, Ctrl-B/Ctrl-F |
| Previous/next question from either choices or notes | PageUp/PageDown |
| Open/leave the current option's note | Tab |
| Record answer and advance, or submit on the last question | Enter |
| Insert a newline in a note | Shift-Enter, Ctrl-Enter, or Alt-Enter |
| Scroll question text and options | Ctrl-Up/Ctrl-Down; Home/End for top/bottom |
| Leave notes, then dismiss the questionnaire from choices | Escape or Ctrl-C |

Inside notes, letters type normally. The editor supports the Composer's Emacs
bindings: Ctrl-A/E, Ctrl-B/F, Ctrl-P/N, Ctrl-W, Ctrl-K/U, and Alt-B/F/D, plus paste.
Choice navigation and scrolling shortcuts apply outside the note editor.

Escape and Ctrl-C preserve the note when returning to choices. From choices or the
skipped-answer confirmation, either dismisses the entire questionnaire without
sending partial answers or cancelling the Assistant Turn or other tools. The
assistant receives a declined result and can continue.

Submission stays locked until the answers are saved. Errors retain your drafts
while the UI remains open. Saved history shows each question, answer, and note,
and distinguishes skipped answers, dismissal, and interruption. Restarting does
not restore drafts or reopen unfinished questionnaires; those calls are
interrupted. Questions have no timeout or automatic answer. If the agent
disconnects, your draft remains visible; Escape or Ctrl-C leaves note editing,
then dismisses the panel locally so you can return to the Composer and exit.

Each call accepts up to 10 questions, with up to 10 suggested options each, plus
**None of the above**. Question text is limited to 2,000 characters, option labels
to 120, option descriptions to 500, and IDs and headers to 64. Oversized requests
return a validation error so the assistant can shorten or split them. These
limits do not truncate existing saved history.

## Themes

Available themes:

- `default`
- `catppuccin`

## Architecture

At a high level, `MisoApp` coordinates the `UI` and the `Agent`. The `Agent` owns the active `Session`, and the `UI` renders a projection of that Session.

The `Agent` also owns session loading, persistence, and switching. Session records capture branch metadata from session creation time when a branch can be resolved. Future provider calls for a resumed session use the current config, not stored model settings.

## Documentation Map

- `CONTEXT.md` - canonical product language and session model
- `src/agent/CONTEXT.md` - session, turn, item, and event language
- `src/auth/CONTEXT.md` - credential source and auth storage language
- `src/provider/CONTEXT.md` - provider, backend, endpoint, and stream language
- `src/ui/CONTEXT.md` - terminal rendering and scrollback language
- `AGENTS.md` - agent workflow and repository conventions
