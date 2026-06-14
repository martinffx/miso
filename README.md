# Miso

Miso is an early work-in-progress terminal coding-agent interface written in Rust.

## Status

Miso is still under active development. The documented commands below are limited to behavior that is backed by the current codebase.

## Current Commands

```bash
cargo run
cargo run -- auth openai
cargo run -- auth openrouter
cargo test
```

## Configuration

Miso reads configuration from `$XDG_CONFIG_HOME/miso/miso.toml` when `XDG_CONFIG_HOME` is set. Otherwise it falls back to `~/.config/miso/miso.toml`.

Example:

```toml
provider = "openai_oauth"
model = "openai/gpt-5.5"
theme = "catppuccin"
log_level = "info"
```

Environment variables can override supported scalar settings:

- `MISO_PROVIDER`
- `MISO_MODEL`
- `MISO_THEME`
- `MISO_LOG_LEVEL`
- `MISO_REASONING_EFFORT`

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

## Themes

Available themes:

- `default`
- `catppuccin`

## Architecture

At a high level, `MisoApp` coordinates the `UI` and the `Agent`. The `Agent` owns the active `Session`, and the `UI` renders a projection of that Session.

## Documentation Map

- `CONTEXT.md` - canonical product language and session model
- `src/agent/CONTEXT.md` - session, turn, item, and event language
- `src/auth/CONTEXT.md` - credential source and auth storage language
- `src/provider/CONTEXT.md` - provider, backend, endpoint, and stream language
- `src/ui/CONTEXT.md` - terminal rendering and scrollback language
- `AGENTS.md` - agent workflow and repository conventions
