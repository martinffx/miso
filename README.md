# Miso

A lightweight terminal coding agent. You bring your opinions through Skills,
Agents, and System Prompts.

> **Alpha.** Miso is under active development. Any `0.x` release may break
> configuration, saved sessions, or CLI flags. See [CHANGELOG.md](CHANGELOG.md).

## Why Miso

- **Native and light.** Claude Code, opencode and pi run on Node, and at times
  they felt bulky and slow. Miso is a single Rust binary with a small memory
  footprint.
- **Terminal, not GUI.** Other harnesses keep pushing you toward their GUI. Miso
  lives in your terminal and writes to its native scrollback.
- **Your harness, not mine.** Your real harness is the agents and skills you
  define. Miso loads yours (`AGENTS.md`, `.agents/skills/`, Markdown agents and
  modes) instead of shipping a pile of built-in skills and opinions you didn't ask
  for.
- **Essentials included.** pi is so minimal that you build everything yourself, and
  zerostack was missing features I wanted. Miso includes subagents, skills, shell
  approval rules, questions, a checklist and resumable sessions, and stops there.
- **Small fixes matter.** Quality-of-life fixes are the priority here, not a side
  project behind a GUI app.

## Install

macOS and Linux (arm64 and x86_64; Linux builds are static):

```sh
curl -LsSf https://github.com/martinffx/miso/releases/latest/download/miso-installer.sh | sh
```

Or build from source with a recent Rust toolchain:

```sh
cargo install --locked --git https://github.com/martinffx/miso
```

Binaries are not signed yet. If macOS blocks one you downloaded in a browser, run
`xattr -d com.apple.quarantine miso`.

## Quick start

```sh
miso auth openai       # sign in with your OpenAI account (or: miso auth openrouter)
miso                   # start a new session in the current project
miso --continue        # reopen the latest session in this project
miso --resume <uuid>   # reopen one exact session
miso --version
```

Configuration lives in `~/.config/miso/miso.toml` (or under `$XDG_CONFIG_HOME`):

```toml
provider = "openai_oauth"   # or openai_api_key, openrouter
model = "openai/gpt-6.1-sol"
theme = "catppuccin"
```

Type `/` for commands, `@` to attach a file, and `?` for help.

## Features

Everything below is covered in [docs/usage.md](docs/usage.md).

- [Keys and commands](docs/usage.md#keys-and-commands): slash commands, Emacs-style
  editing, steering while the agent works, history recall
- [Configuration](docs/usage.md#configuration): every `miso.toml` key, environment
  overrides, logs
- [Modes](docs/usage.md#modes) and
  [instruction files](docs/usage.md#instruction-files): your system prompts
- [Skills](docs/usage.md#skills) and [subagents](docs/usage.md#subagents):
  Markdown definitions you control
- [File references](docs/usage.md#file-references): `@path` with ranked fuzzy search
- [Shell permission rules](docs/usage.md#shell-permission-rules): approve once,
  allow patterns, never a sandbox
- [Sessions](docs/usage.md#sessions), [checklist](docs/usage.md#checklist),
  [questions](docs/usage.md#questions), [themes](docs/usage.md#themes)

## Development

```sh
make test       # run all tests
make lint       # check formatting and run strict Clippy
make fmt        # fix formatting
make run        # start Miso
make build      # release build
```

Run `make help` for the full list. Design decisions live in [docs/adr](docs/adr)
and feature specs in [docs/specs](docs/specs). `CONTEXT.md` files define the
project's language: [root](CONTEXT.md), [agent](src/agent/CONTEXT.md),
[auth](src/auth/CONTEXT.md), [provider](src/provider/CONTEXT.md),
[ui](src/ui/CONTEXT.md). Agent workflow conventions are in [AGENTS.md](AGENTS.md).

## Releasing

Commits follow [Conventional Commits](https://www.conventionalcommits.org). On every
push to `main`, [release-plz](https://release-plz.dev) opens or updates a release PR
that bumps the version and writes `CHANGELOG.md`. A breaking change (`feat!:`) bumps
the minor version while Miso is `0.x`. Merging the PR tags `vX.Y.Z`, and
[cargo-dist](https://opensource.axo.dev/cargo-dist/) builds the binaries and
publishes the GitHub Release.

## License

[MIT](LICENSE)
