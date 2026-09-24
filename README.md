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

## Configuration

Miso reads configuration from `$XDG_CONFIG_HOME/miso/miso.toml` when `XDG_CONFIG_HOME` is set. Otherwise it falls back to `~/.config/miso/miso.toml`.

Session records are stored under the same config-home tree:

- `$XDG_CONFIG_HOME/miso/sessions/{project-key}/{session-id}.json`
- `~/.config/miso/sessions/{project-key}/{session-id}.json`

Sessions are scoped by project, not by worktree path. Linked worktrees of the same repository share the same project session namespace.

Example:

```toml
provider = "openai_oauth"
model = "openai/gpt-5.5"
mode = "code"
theme = "catppuccin"
log_level = "info"
file_reference_git_timeout_ms = 2000

[tools.limits]
arguments_bytes = 1048576
calls_per_turn = 32
concurrent_tools = 4
edit_source_bytes = 10485760
edit_result_bytes = 10485760
```

Environment variables can override supported scalar settings:

- `MISO_PROVIDER`
- `MISO_MODEL`
- `MISO_THEME`
- `MISO_LOG_LEVEL`
- `MISO_REASONING_EFFORT`

`file_reference_git_timeout_ms` limits the background `git status` used to rank File References. It defaults to `2000`; if Git does not finish in time, File References remain available without Git-change ranking.

`tools.limits` bounds provider-controlled tool workloads. All values must be greater
than zero; omitted values use the defaults shown above.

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

Miso advertises native `read`, `write`, exact-text `edit`, and `shell` tools to supported
Providers. File tools and the file picker use the Workspace Root: the Git worktree
root, or the canonical launch directory outside Git. File tool paths that escape
it, including traversal and symlink escapes, are rejected. Shell commands are
unsandboxed and can access paths outside this root.
`read` supports bounded UTF-8 text, while `write` creates or atomically replaces
text files and `edit` replaces one exact match (or all matches when requested).

Plan Mode advertises `read` only. Code Mode and custom Modes advertise all three
file tools plus `shell`. Tool calls and outputs are retained in the Session and Miso automatically
continues the Assistant Turn after requested tools settle.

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
