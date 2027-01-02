# Agent Instructions

This project uses **bd** (beads) for issue tracking. Run `bd prime` for full workflow context.

## MANDATORY: load the miso-development skill first

Before building any new feature or changing code in this repo, you MUST load the **miso-development** skill (`.claude/skills/miso-development`, source in `.agents/skills/miso-development/`) and follow its routing table. It covers the UI, the Agent, providers, tools, storage and testing, and points to the ADRs and `CONTEXT.md` files that bind each area. Do not start implementing before you have read the reference the routing table names for your task.

## Quick Reference

```bash
bd ready              # Find available work
bd show <id>          # View issue details
bd update <id> --claim  # Claim work atomically
bd close <id>         # Complete work
bd dolt push          # Push beads data to remote
```

## Non-Interactive Shell Commands

**ALWAYS use non-interactive flags** with file operations to avoid hanging on confirmation prompts.

Shell commands like `cp`, `mv`, and `rm` may be aliased to include `-i` (interactive) mode on some systems, causing the agent to hang indefinitely waiting for y/n input.

**Use these forms instead:**

```bash
# Force overwrite without prompting
cp -f source dest           # NOT: cp source dest
mv -f source dest           # NOT: mv source dest
rm -f file                  # NOT: rm file

# For recursive operations
rm -rf directory            # NOT: rm -r directory
cp -rf source dest          # NOT: cp -r source dest
```

**Other commands that may prompt:**

- `scp` - use `-o BatchMode=yes` for non-interactive
- `ssh` - use `-o BatchMode=yes` to fail instead of prompting
- `apt-get` - use `-y` flag
- `brew` - use `HOMEBREW_NO_AUTO_UPDATE=1` env var

<!-- BEGIN BEADS INTEGRATION v:1 profile:minimal hash:ca08a54f -->
## Beads Issue Tracker

This project uses **bd (beads)** for issue tracking. Run `bd prime` to see full
workflow context and commands.

### BD Quick Reference

```bash
bd ready              # Find available work
bd show <id>          # View issue details
bd update <id> --claim  # Claim work
bd close <id>         # Complete work
```

### Rules

- Use `bd` for ALL task tracking — do NOT use TodoWrite, TaskCreate, or markdown TODO lists
- Run `bd prime` for detailed command reference and session close protocol
- Do NOT use `bd remember` or MEMORY.md files: lasting knowledge lives in ADRs (`docs/adr/`), `CONTEXT.md` files, specs (`docs/specs/`) and this `AGENTS.md`

## Session Completion

**When ending a work session**, you MUST complete ALL steps below. Work is NOT complete until `git push` succeeds.

**MANDATORY WORKFLOW:**

1. **File issues for remaining work** - Create issues for anything that needs follow-up
2. **Run quality gates** (if code changed) - Tests, linters, builds
3. **Update issue status** - Close finished work, update in-progress items
4. **PUSH TO REMOTE** - This is MANDATORY:

   ```bash
   git pull --rebase
   bd dolt push
   git push
   git status  # MUST show "up to date with origin"
   ```

5. **Clean up** - Clear stashes, prune remote branches
6. **Verify** - All changes committed AND pushed
7. **Hand off** - Provide context for next session

**CRITICAL RULES:**

- Work is NOT complete until `git push` succeeds
- NEVER stop before pushing - that leaves work stranded locally
- NEVER say "ready to push when you are" - YOU must push
- If push fails, resolve and retry until it succeeds
<!-- END BEADS INTEGRATION -->

## Pull Requests

- Merge PRs with rebase (`gh pr merge --rebase`), never squash.
- Ask before merging, pushing or opening a PR.

## Build & Test

```bash
make lint   # fmt check, file sizes, plain cargo check --workspace, clippy -D warnings (what CI runs)
make test   # blaze test locally (cargo test --locked --workspace in CI)
cargo test --locked -p miso-core <path>   # focused tests in one crate
cargo test --locked -p miso   # the binary crate (src/) and tests/daemon.rs
make fmt    # fix formatting
```

## Development Practices

Binding decisions live in `docs/adr/`; this is the short form.

- **Parse, don't validate.** Turn external or loosely-typed input into a valid type once, at the boundary (deserialization, config load, provider wire events). Downstream code relies on the type. Example: `RawSession` → `Session::try_from`. ([ADR-0003](docs/adr/0003-type-driven-simplification-and-file-size.md))
- **Make impossible states impossible.** Replace correlated `Option`/`bool` fields with an enum whose variants are the real states; let the type carry the rule instead of a runtime guard. ([ADR-0003](docs/adr/0003-type-driven-simplification-and-file-size.md))
- **Test at the edges, test behaviour.** Drive a View or Component through its public inputs and outputs, fake only its external dependencies (provider, store, terminal, filesystem, clock), and assert on events, frames, records and commands, never on private fields. ([ADR-0003](docs/adr/0003-type-driven-simplification-and-file-size.md))
- **Layered, with a hard UI / Agent / Provider split.** The UI is a set of Views on tuirealm, which draw with Components on a frame tick. The Agent owns the Session: the UI sends it `Command`s through the Agent Store and reads the published Session through it. The Agent reaches models only through `trait Provider`. The UI never imports providers; nothing below the UI imports it. ([ADR-0008](docs/adr/0008-event-driven-layered-architecture.md))
- **Sameness and typed views.** A Session changes only by copy-on-write and `Same` detects it by pointer, so no-ops publish nothing ([ADR-0012](docs/adr/0012-change-detection-by-structural-sharing.md)). Views take typed Props from O(1) selectors, keep derived values in a `Memo`, and each frame's Session steps run only when their slice moved ([ADR-0013](docs/adr/0013-lazy-typed-views-over-the-published-session.md)).
- **React-style Views, stores and a frame tick.** A View is a tuirealm `AppComponent` that owns its local state, selects from the Agent Store and the UI Store in its draw and draws with Components; state the layout needs lives in the UI Store. A frame runs named steps, each run only when its slice moved; there is no effect primitive. The turn summary and the Screen are derived, not stored. ([ADR-0014](docs/adr/0014-react-style-components-stores-and-a-frame-tick.md))
- **Domain modelling.** Miso is one bounded context whose glossary is split by module (see the Documentation Map). Define each term once, in the `CONTEXT.md` of the module that owns it. Name types and functions with glossary terms, never the `_Avoid_` words, and update the owning `CONTEXT.md` in the same change. `CONTEXT.md` is a glossary only, with no implementation detail. Write an ADR only when a decision is hard to reverse, surprising without context, and a real trade-off.
- **Human-sized files.** 1000 lines per file (tests included) is a hard limit checked by `make lint`; aim for under 500. A big file is a prompt to look for an unencoded state machine, not a reason to split arbitrarily. ([ADR-0003](docs/adr/0003-type-driven-simplification-and-file-size.md))

When you are designing or changing a module's interface, deciding where a seam goes, handling untrusted input at the edges, or choosing the level to test at, load the skill for designing deep modules, if one is available. When you are pinning down domain terminology or recording an architectural decision, load the skill for building and sharpening the domain model, if one is available.

## Theme Configuration

Miso supports user-configurable color themes via a TOML config file.

### Config File Location

`$XDG_CONFIG_HOME/miso/miso.toml` when `XDG_CONFIG_HOME` is set, otherwise `~/.config/miso/miso.toml` (Linux/macOS)

### Available Themes

- `default` — Cyan accent, clean borders (used when no config exists)
- `catppuccin` — Catppuccin Mocha palette with lavender accents
- `dracula`, `gruvbox`, `solarized`

### Example Config

```toml
# ~/.config/miso/miso.toml
theme = "catppuccin"
```

If the config file is missing or the theme is unrecognized, the `default` theme is used.

`/config` can change and save the theme (and other settings) without editing the file; `/theme`, `/model` and `/mode` also save their pick, unless an env var locks the key (mode has none) or no config is loaded, which makes the pick session-only; Shift-Tab mode cycling stays session-only.

## Documentation Map

Miso is one bounded context; its glossary is split across the files below by owning module. A term is defined once, in the file that owns it.

- `README.md` - human-facing project overview, commands, and configuration
- `docs/adr/` - binding design decisions: type-driven modelling and testing (0003), shell permissions (0004, 0005), scope (0007), architecture (0008), Scrollback Mode's inline viewport (0009, superseded by 0024), stateless provider calls (0010), session as shared state (0011), change detection by structural sharing (0012), typed views over the published Session (0013), React-style components, stores and a frame tick (0014), Agent daemon, client protocol and `miso acp` (0015), auto approval by a decision model (0016), yolo mode (0017), OS-native shell sandbox (0018), Claude process as a cache (0019), lasting Subagents with one loop per Assignment (0020), providers are configuration (0021), MCP servers from `miso.toml` (0022), permissions decide and the sandbox contains (0023), Fullscreen Mode as the only mode and the removal of Scrollback Mode (0024), workspace crates (0025), plan review and approval (0026), Clients hold a Window of a Session (0028), idle loops drop their history (0029)
- `crates/` - workspace crates: `core` (`miso-core`, shared types and pure rules), `agent/session` (`miso-session`, the live Session and its log), `agent/tools` (`miso-tools`: tools, sandbox, MCP and auto approval), `agent/loop` (`miso-agent`: the loop and Subagents), `daemon/client` (`miso-client`, the wire protocol, the socket client and the rules for following a Session), `daemon/server` (`miso-daemon`: hosts Sessions, serves Clients and builds providers), `daemon/acp` (`miso-acp`), `daemon/print` (`miso-print`, the Client for `miso -p`), `ui/{components,store,views,app}` (`miso-ui-components`, `miso-ui-store`, `miso-ui-views` and the application, `miso-ui`), `provider/{http,claude}` (`miso-provider-http` with credentials and OAuth, `miso-provider-claude`) and `claude-agent`; `src/` is the `miso` binary: wiring, CLI and `main` (ADR-0025)
- `docs/ui-architecture.md` - UI architecture guide: layers and data flow, component anatomy, the React mapping, rules and testing
- `CONTEXT.md` - canonical product language and session model
- `crates/agent/CONTEXT.md` - session, turn, item, and event language
- `crates/provider/http/CONTEXT.md` - credential source and auth storage language
- `crates/provider/CONTEXT.md` - provider, backend, endpoint, and stream language
- `crates/ui/CONTEXT.md` - terminal rendering language
- `docs/specs/2026-12-16-miso-acp/design.md` - `miso acp` (`crates/daemon/acp`): Miso as an ACP v1 agent for editors such as Zed; a Client of the Daemon that never imports `ui` or `provider`, with SDK types kept inside `crates/daemon/acp`

## Scope

- Product scope is minimal, terminal-only and plugin-free; extend through subagents, skills, system prompts and MCP servers defined in `miso.toml` or in a repo's `.mcp.json` once the user approves it. See [ADR-0007](docs/adr/0007-minimal-terminal-only-scope.md) and [ADR-0022](docs/adr/0022-mcp-servers.md).
