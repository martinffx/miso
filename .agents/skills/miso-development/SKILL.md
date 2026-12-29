---
name: miso-development
description: Build or change code in the Miso repo (a terminal coding agent in Rust). Use before adding any feature or editing src/, crates/, tests/ or docs/adr in this repo, including UI Views and Components, Agent loop, providers, tools, shell permissions, session storage, prompts and tests. Routes to the layer rules, ADR index, UI View convention, effects, testing, anti-pattern, agent, provider, tool, storage and workflow references.
---

# Miso development

Miso is a minimal, terminal-only, plugin-free coding agent (ADR-0007). Binding decisions live in `docs/adr/`; the glossary lives in per-module `CONTEXT.md` files. This skill tells you where things are and which rules apply. It links docs instead of copying them.

## Repo map

Miso is a Cargo workspace (ADR-0025). `crates/core` (`miso-core`) holds shared types and pure rules: the Session types, `Action`, projection, permission rules, config, prompts, skills, keymap, `Replica`, and `trait Provider`, `trait Tool` and `WorkspaceResolver`. `crates/claude-agent` runs Claude Code. `src/` is the `miso` binary: wiring (`app.rs`), CLI and `main`.

1. Agent (`crates/agent/loop/`): owns the Session through `LiveSession`, runs the loop (`agent_loop.rs`), receives `Command`s (`command.rs`), publishes Sessions.
2. UI (`crates/ui/`, four crates): a frame tick (120 a second, slower at rest) over Views on tuirealm. `components/` typed Props, drawing, themes and the miso-free kit (`Memo`, `ScrollList`), `store/` Agent Store, UI Store, Screen, `views/` the Views, `app/` Runtime, App view, steps and terminal. `src/app/remote.rs` runs it.
3. Provider and Auth (`crates/provider/http`, `crates/provider/claude`; `crates/daemon/server/src/factory.rs` picks one): provider clients behind `trait Provider` (`crates/core/src/provider/trait_def.rs`); credentials and OAuth.
4. Tools and storage (`crates/agent/tools/src/tool/`, `crates/agent/tools/src/tools/`, `crates/agent/session/src/session_store.rs`): `trait Tool` (`crates/core/src/tool/protocol.rs`), scheduler, Session Logs.
   MCP servers: `crates/core/src/config/mcp.rs` parses definitions, `crates/agent/tools/src/mcp/` is the only code that imports `rmcp` (connections), `crates/agent/tools/src/tools/mcp.rs` is the tool adapter, `crates/core/src/mcp_permissions.rs` the MCP Rules, `crates/agent/loop/src/agent_loop/mcp_servers.rs` owns a root's servers and its Tool Registry, and starts them.
5. `src/main.rs` and `src/cli.rs` are the entry points.
   - `miso daemon` runs the Agent daemon (`crates/daemon/server`).
   - `miso acp` serves an editor over ACP v1 as a Client (`crates/daemon/acp`, design in `docs/specs/2026-12-16-miso-acp/`). It imports neither `ui` nor `provider` and keeps SDK types inside it.
   - `miso -p` answers one prompt. `src/print.rs` connects to the Daemon or hosts the Server in process. `crates/daemon/print` (`miso-print`) runs the Client.
   - Interactive launches run the UI as a Client (`src/app/remote.rs`, `src/app.rs`).

## Commands

```bash
make lint   # fmt check, file sizes, plain cargo check --workspace, clippy -D warnings (what CI runs)
make test   # blaze test locally (cargo test --locked --workspace in CI)
cargo test --locked -p miso-core <path>   # focused tests in one crate
cargo test --locked -p miso   # the binary crate (src/) and tests/daemon.rs
make fmt    # fix formatting
```

## Required reading

Before any code change, read [testing](references/testing.md) and [anti-patterns](references/anti-patterns.md). Re-check your diff against anti-patterns before you finish.

## Routing table

| If you are... | Read |
| --- | --- |
| Deciding where code goes, touching a layer boundary, naming a term, writing an ADR | [layers-and-adrs](references/layers-and-adrs.md) |
| Adding or changing a View, Component, key handler, prompt or any UI state | [ui-components](references/ui-components.md) |
| Translating a React idea (state, memo, effect, context) into this UI | [react-mapping](references/react-mapping.md) |
| Reacting to a Session change, adding a frame step, or touching `Same` and the step predicates | [effects-and-session](references/effects-and-session.md) |
| Touching `LiveSession`, the loop, `Command`, cancel or steering, subagents, projection or materialization | [agent](references/agent.md) |
| Adding or changing a provider, a model, the Responses client or credentials | [providers-and-auth](references/providers-and-auth.md) |
| Adding or changing a tool, shell permission rules or the workspace boundary | [tools-and-permissions](references/tools-and-permissions.md) |
| Changing the Session Log or stored session format, `miso.toml`, themes, modes, instructions, skills or slash commands | [session-store-and-config](references/session-store-and-config.md) |
| Tracking work with `bd`, writing a spec or commit, closing a session, or releasing | [workflow-and-release](references/workflow-and-release.md) |

## Workflow

1. Read the required references, the routing row for your task, then the ADRs it names.
2. Use glossary terms from the owning `CONTEXT.md`; never the `_Avoid_` words. Update that `CONTEXT.md` in the same change.
3. Parse input into a valid type once at the boundary; make impossible states unrepresentable (ADR-0003).
4. Test behaviour at the edges. While iterating, run the focused tests for the modules you changed; run `make lint` and `make test` once before a batch or PR is done.
5. Track work with `bd`, not markdown TODO lists (see `AGENTS.md`).

The UI architecture how-to is `docs/ui-architecture.md`; the references here add checklists and file pointers on top of it.
