# Miso

A minimal, keyboard-first coding agent for the terminal.

## Principles

- **Terminal only.** Miso is a TUI and will never ship a GUI. It is driven from
  the keyboard, fills the terminal's screen and scrolls the conversation itself.
- **Minimal, no bloat.** One native Rust binary and a small set of built-in
  tools: `read`, `write`, `edit`, `shell`, `skill`, `todo`, `question` and the root tools
  `subagent` and `plan`.
  No bundled workflows or opinions you didn't ask for.
- **Familiar, and borrowed.** The interface follows Claude Code's shape: a
  Composer at the bottom and the conversation above it. Miso takes
  the best ideas from other harnesses, as long as they fit these principles.
- **Extend, don't plug in.** Add behaviour with subagents, skills and system
  prompts (Modes and `AGENTS.md`), and MCP servers you define in `miso.toml`.
  There is no plugin system, and there won't be one.

## Install

macOS and Linux (arm64 and x86_64; Linux builds are static):

```sh
curl -LsSf https://github.com/martinffx/miso/releases/latest/download/miso-installer.sh | sh
```

Or build from source with a recent Rust toolchain:

```sh
cargo install --locked --git https://github.com/martinffx/miso
```

An installed release asks before it updates itself; set `update` to `"auto"` or
`"off"`, or run `miso update` ([Updates](docs/usage.md#updates)). Source builds do
not update. If you have v0.1.0, run the installer once more.

Binaries are not signed yet. If macOS blocks one you downloaded in a browser, run
`xattr -d com.apple.quarantine miso`.

## Quick start

```sh
miso auth openai       # sign in with your OpenAI account (or: miso auth openrouter)
miso auth logout openai # remove a saved credential
claude auth login      # or use a Claude plan through Claude Code, with model claude-agent/claude-opus-5-5
miso                   # start a new session in the current project
miso --quiet           # summarise thoughts and tool calls
miso --verbose         # show tool inputs and outputs
miso --continue        # reopen the latest session of this workspace root
miso sessions          # list this directory's sessions, newest first (--all: every project)
miso --resume          # pick one of them from a list
miso --resume <uuid>   # reopen one exact session, from any worktree of the project (miso prints the command on exit)
miso --yolo            # shell and MCP calls skip prompts (also works with --continue / --resume)
miso status            # is the background daemon running? (also: miso start, stop, restart)
miso --version
```

[Ask one question from the shell](docs/usage.md#one-prompt-from-the-shell) with
`-p`. You can pipe in text and redirect the answer to a file. Tool calls, errors
and the command to resume the session go to stderr.

```sh
miso -p "How do I run the tests?"
git diff | miso -p "Review this diff for regressions" > review.md
```

Configuration lives in `~/.config/miso/miso.toml` (or under `$XDG_CONFIG_HOME`):

```toml
model = "openai/gpt-6.2-sol"   # or e.g. openrouter/moonshotai/kimi-k3, claude-agent/claude-opus-5-5
theme = "catppuccin"
# verbosity = "normal"                  # quiet | normal (default) | verbose
# cursor = "bar"                        # block (default) | bar | underline
# cursor_blink = false                  # keeps it steady; blinks by default
# decision_model = "openai/gpt-6-luna"  # optional Model ID for automated approval review
# auto_approval = false                 # default for new sessions; requires decision_model

# Any Responses or Chat Completions provider can be configured; see docs/providers.md.
# [providers.example]
# url = "https://<provider-host>/v1"
# endpoint = "chat_completions"         # or "responses"
# credential = "EXAMPLE_API_KEY"       # the environment variable that holds the token

# URL overrides for openrouter and openai log a warning when they start or change; requests and the credential go there.
# [openrouter]
# url = "https://<proxy-host>/api/v1"
# [openai]                              # API key credential only; fails with a stored ChatGPT login
# url = "https://<proxy-host>/v1"

# [projects."/path/to/repo"]            # written by the trust prompt and /trust
# trust = "trusted"                     # trusted | untrusted; untrusted folders get a read-only shell sandbox

# [permissions]
# mcp = ["docs/*", "github/get_issue"]  # MCP calls that skip approval: server/tool or server/*

# [mcp.servers.docs]                    # an HTTP server
# url = "https://mcp.example.com/mcp"
# headers = { Authorization = "Bearer ${DOCS_TOKEN}" }

# [mcp.servers.github]                  # a stdio server
# command = "github-mcp-server"
# args = ["stdio"]
# env = { GITHUB_TOKEN = "${GITHUB_TOKEN}" }
# tools = ["get_issue", "search_code"]  # default: every tool
# startup_timeout_ms = 10000            # default
# tool_timeout_ms = 300000              # default
```

`[providers.<name>]` entries define a provider in `miso.toml`. Example entries
for Cloudflare AI Gateway, Modal, Fireworks, Together, Groq, DeepInfra, Cerebras,
Nebius Token Factory, Baseten, OpenCode Go and OpenCode Zen are in
[docs/providers.md](docs/providers.md). The keys and rules are in
[docs/usage.md](docs/usage.md#configured-providers).

To run a signed-in coding CLI as Main or a Subagent, add an
[ACP profile](docs/providers.md#external-agents-over-acp) and pick
`<profile>/default` with `/model` for Main. The CLI controls its tools and
permissions. See [running an external agent](docs/usage.md#running-an-external-agent)
for delegation, recovery and compatibility limits.

MCP servers run outside the shell sandbox with your full authority. `/mcp` lists them and lets
you reconnect, disable or enable one, and answer a repo's `.mcp.json`, which starts nothing until
you approve it. A new or edited definition in `miso.toml` applies after `/restart`. See
[MCP servers](docs/usage.md#mcp-servers).

Miso opens a [fullscreen transcript](docs/usage.md#the-fullscreen-transcript) that
fills the terminal: PageUp or the wheel scrolls, and F3 finds. Drag to select and
release to copy. You can drag within the transcript or across the rows below it,
from the Composer through the Status Bar to the agent list. The Status Bar shows
cached input tokens and their share of all input tokens, for example
`⟳99.2M (97.7%)`.

Ctrl+O switches between [normal and verbose](docs/usage.md#how-much-detail-to-show)
by default. Start in quiet with `miso --quiet` and Ctrl+O switches
between quiet and normal. Click anywhere on `▸ 13 tools called` to see all 13
calls. Click `▾ 13 tools called` to fold them again. Thoughts open and close
separately. Choose a starting level in `/config` under General. A launch flag
overrides it for that run.

Type `/` for commands (including `/auto` to toggle automated approval review and `/trust` to trust or distrust the folder for the shell sandbox), `@` to
attach a file, and `?` for help.

Type `!` first in an empty Composer to run a shell command yourself, such as
`!git status`. It runs without approval or sandbox, as in your own shell, in any Mode. While it runs, the transcript
shows its last three lines, a count of the earlier ones and a timer; once it
finishes it collapses to one line, `> shell(git status)`, plus its last three lines
if it failed. The model is sent the
command and its output, not the text you typed, and answers it, unless you cancelled
it or a prompt is already waiting. Esc, Ctrl-C or Backspace on an empty draft leaves
the shell command and keeps what you typed.

## Features

Everything below is covered in [docs/usage.md](docs/usage.md).

- [Keys and commands](docs/usage.md#keys-and-commands): slash commands, Emacs-style
  editing, steering while the agent works, history recall
- [Fullscreen transcript](docs/usage.md#the-fullscreen-transcript): scrolling, find,
  selection and copy
- [Keybindings](docs/usage.md#keybindings): rebind any key, with a leader key and
  key sequences
- [Config Prompt](docs/usage.md#the-config-prompt): `/config` to view and save settings
- [Configuring Miso](docs/usage.md#configuring-miso): where Miso reads
  configuration, with [`miso.toml`](docs/usage.md#misotoml) keys, environment
  overrides and logs
- [Review a plan](docs/usage.md#review-a-plan) before building it: ask for one or type
  `/plan`, read it rendered and fullscreen, edit it in your editor, then approve it (in
  this conversation or a clean one) or send it back
- [Modes](docs/usage.md#modes) and
  [instruction files](docs/usage.md#instruction-files): your system prompts
- [Providers and models](docs/usage.md#providers-and-models): Model IDs, credentials and
  configured providers ([named providers](docs/providers.md))
- [Skills](docs/usage.md#skills) and [subagents](docs/usage.md#subagents):
  Markdown definitions you control
- [File references](docs/usage.md#file-references): `@path` with ranked fuzzy search
- [Yolo Mode](docs/usage.md#yolo-mode): `miso --yolo` or `/yolo` runs readable,
  in-workspace shell calls without a prompt and refuses the rest, except a program run by a
  path outside the workspace, which follows the normal rules (the guard is lexical, not a
  sandbox), and MCP calls run without a prompt; a new Session (`/clear`) starts with it off
- [Shell permission rules](docs/usage.md#shell-permission-rules) and
  [approval prompts](docs/usage.md#approval-prompts): approve once, allow patterns,
  optional `/auto` review
- [Shell sandbox](docs/usage.md#the-shell-sandbox): shell calls run in an OS sandbox by
  default, and the model must ask to leave it
- [MCP servers](docs/usage.md#mcp-servers): stdio and HTTP servers from `miso.toml`, or from a
  repo's `.mcp.json` once you approve it, with a `/mcp` menu to reconnect, disable or enable them, approval by `server/tool` rules, `/auto` review and `/permissions`; no OAuth, no SSE
- [Sessions](docs/usage.md#sessions), [checklist](docs/usage.md#checklist),
  [questions](docs/usage.md#questions), [themes](docs/usage.md#themes),
  [spinner verbs](docs/usage.md#spinner-verbs)

## Keybindings

Rebind keys in the `[keybinds]` table of `miso.toml`. Commas separate
alternatives, spaces make a sequence, `"none"` or `""` unbinds, and an entry
replaces that action's defaults, and wins over any default key it clashes with.
Shift cannot modify a character (write `ctrl+b`, not `ctrl+shift+b`).

```toml
[keybinds]
leader = "ctrl+x"                      # "none" disables leader bindings
"command.model" = "<leader>m,ctrl+o"
"command.theme" = "<leader>t y"
"composer.cycle_mode" = "none"
```

After the leader, a which-key popup lists the next keys (sequences and the popup
apply only in the Composer; picker and prompt keys are fixed). Default leader
bindings: `h` help, `n` clear, `q` quit, `m` model, `p` plan, `t` theme,
`o` mode, `a` agents, `s` permissions, `c` config, `i` mcp, `r` restart, `x` exit. An
invalid entry stops Miso at startup with an error naming it. All actions and
defaults are in [docs/usage.md](docs/usage.md#keybindings).

## Development

```sh
make test       # run all tests (Blaze locally when installed, Cargo in CI)
make lint       # check formatting, file sizes, a plain build and strict Clippy
make fmt        # fix formatting
make run        # start Miso (Blaze locally when installed, Cargo in CI)
make build      # release build
make storybook  # run the UI Storybook mock (needs bun, plus Node 20.19+ or 22.12+ when node is on PATH)
```

Run `make help` for the full list. Design decisions live in [docs/adr](docs/adr)
and feature specs in [docs/specs](docs/specs). `CONTEXT.md` files define the
project's language: [root](CONTEXT.md), [agent](crates/agent/CONTEXT.md),
[auth](crates/provider/http/CONTEXT.md), [provider](crates/provider/CONTEXT.md),
[ui](crates/ui/CONTEXT.md). Agent workflow conventions are in [AGENTS.md](AGENTS.md).

## Releasing

Commits follow [Conventional Commits](https://www.conventionalcommits.org). Every
push to `main` replaces the draft [GitHub Release](https://github.com/martinffx/miso/releases)
with binaries and release notes. Publishing the draft tags `vX.Y.Z`.

Releases start at `v0.1.0`. During 0.x, features and breaking changes bump
the minor version. Fixes and maintenance bump the patch. We'll decide explicitly
when to ship 1.0.0. Mark breaking changes with `!` (e.g. `feat(cli)!:`) or a
`BREAKING CHANGE:` footer so `scripts/release.sh` lists them first in the notes.

## License

[MIT](LICENSE). Parts are derived from [OpenAI Codex](https://github.com/openai/codex) under
Apache-2.0; see [NOTICE](NOTICE) and [LICENSE-CODEX](LICENSE-CODEX).
