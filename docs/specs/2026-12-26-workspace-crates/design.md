# Workspace crates

Tracker: miso-xyw.

## Problem

Miso is one crate of about 240k lines, two thirds of them tests. An edit anywhere recompiles all of it, and a new worktree rarely gets a cache hit on it.

kache's log for 25-26 December shows:

- 23-27 s for each recent edit rebuild of `miso`
- 2-3 min for the slowest `miso` compiles that missed the cache
- 17% of compile time served from the cache

Everyone who changes Miso pays this, people and agents alike, and most of all in parallel worktrees. The layering in ADR-0008 is also checked only in review.

## Scope

**In scope**

- Split `src/` into the crates below, cut along seams the code already has.
- Give each crate a small public surface.
- Redefine Component and View in the UI's language, and rename the modules to match.

**Out of scope**

- Any change to behaviour, wire format, Session Log or config.
- Bazel or a remote cache. Test-result caching is worth looking at once there are crates to cache.
- The Anthropic API client and a provider that drives an external ACP agent. Each needs its own spec.
- A generic store library.

## User Stories

- **US-1 (must):** As a developer, I want an edit to rebuild and test only its own area, so that the edit loop is short.
  - Given a one-line edit in one crate, when I run that crate's tests, then Cargo compiles that crate and nothing beside or above it.
  - The time beats the recorded baseline for an edit in the UI, the agent and a provider.
- **US-2 (must):** As a developer, I want the layers enforced by the compiler.
  - Given a UI module, when it imports a provider or the agent loop, then the build fails.
- **US-3 (must):** As a user, I notice nothing.
  - Given an existing Session, config and Daemon socket, when I run the new build, then they work as before.
- **US-4 (should):** As a developer, I want a new worktree to reuse compiled crates.
  - Given a commit that changes no source in a crate, when I build it, then that crate's cache key has not changed because of the commit.
- **US-5 (should):** As a developer, I want Component and View to mean what they mean elsewhere.

## Constraints

- No code moves until the open PRs merge: #146, #147, #148, #149, #150, #152, #156 and #157. (#153 merged on 26 December.)
- Each crate is 10-50k lines, tests included. Exceptions are named below.
- 1000 lines per file still holds (ADR-0003).
- A step may land as several PRs, and `main` works after each one.

## Context

| Concern | Existing solution | Decision | Current requirement |
|---|---|---|---|
| Model calls | `trait Provider` | reuse, move to core | US-2 |
| Finding a provider by id | `ProviderPool`, passed to the loop through closures | new trait `Providers` | US-1: a provider edit must not rebuild the agent |
| Tools | `trait Tool` | reuse, move to core | US-2 |
| MCP calls | `trait McpCaller` | reuse, make public | US-1 |
| Auto approval reviews | `trait ReviewResolver` | reuse, make public | US-1 |
| UI's link to the Daemon | `trait DaemonConnection` | reuse, make public | US-1 |
| Terminal | `trait MisoTerminal` | reuse | US-1 |
| Building a root's loop | `daemon/host.rs` assembles `LoopConfig` and `LoopWiring` | modify: one entry point in `miso-agent` | US-2 |
| Commit in the build id | `build.rs`, read in `src/protocol.rs` | modify: only the binary reads it | US-4 |

Facts that shape the design:

- The UI is the largest area (77k lines with the fullscreen work). It needs shared types, the protocol and the Client, and nothing from the loop or the providers.
- The loop takes only `ProviderPool` and `ActiveProvider` from the provider factory, plus credential status.
- `agent_loop` and `subagents` call each other.
- No provider imports another. `openai` and `openrouter` are thin layers over the shared Responses client.
- `src/protocol.rs` uses `CARGO_PKG_VERSION` for the compatibility check between Client and Daemon.
- An earlier decision (miso-xrq5) was to stay one crate. The code has since grown from about 112k lines (5 December) to 240k.

## Architecture

### Layout

Cargo sees a flat set of crates. Folders group them into five categories. There are no umbrella crates that only re-export, because they add rebuilds and hide nothing.

```
crates/
  core/
  provider/  http/  claude/
  agent/     session/  tools/  loop/
  daemon/    client/  server/  acp/
  ui/        components/  store/  app/
  claude-agent/        (exists, unchanged)
src/                   the miso binary
```

Line counts include tests and come from the fullscreen branch (#152). They are estimates: moving items between crates shifts them a little.

| Category | Crate | Hides | May import | Lines |
|---|---|---|---|---|
| **core** | `miso-core` | Session types and rules, permission rules, projection, config, project, prompts, skills, keymap, `Replica` | none of ours | ~44k |
| **provider** | `miso-provider-http` | Responses and Chat clients, SSE, `openai`, `openrouter`, credentials and OAuth | core | ~11k |
| | `miso-provider-claude` | running Claude Code as a provider | core, `claude-agent` | ~4k |
| **agent** | `miso-session` | the live Session, its Feed, Session Logs, startup | core | ~12k |
| | `miso-tools` | scheduler, file and shell tools, OS sandbox, MCP, auto approval | core | ~18k |
| | `miso-agent` (`agent/loop`) | the loop and Subagents | core, session, tools | ~47k |
| **daemon** | `miso-client` | wire protocol, socket client | core | ~3k |
| | `miso-daemon` (`daemon/server`) | hosting Sessions, serving Clients, building providers | core, session, tools, agent, client, both providers | ~13k |
| | `miso-acp` | the ACP v1 mapping for editors | core, client | ~16k |
| **ui** | `miso-ui-components` | stateless, reusable tuirealm components, themes, `Memo`, `ScrollList` | core | ~17k |
| | `miso-ui-store` | the Agent, UI and Composer Stores, their Selectors, the Client's Session copy | core, client | ~12k |
| | `miso-ui` (`ui/app`) | the stateful application: Views, frame tick, steps, terminal, clipboard | core, client, components, store | ~48k |
| binary | `miso` | app wiring, CLI, `main` | all | ~2k |

Under 10k on purpose:

- `miso`: only the binary.
- `miso-provider-claude`: a separate transport.
- `miso-client`: the one contract the Daemon and every Client share.
- `claude-agent` (~2.5k): ported code under its own licence.

Close to 50k:

- `miso-ui`: if Find takes it over, split the Views (~25k) from the runtime (~22k).
- `miso-agent`: only about 10k is production code. Look for a new seam before adding to it.

Providers are grouped by how Miso reaches the model, not by vendor. A provider defined in `miso.toml` stays configuration over `miso-provider-http` (ADR-0021). An Anthropic API client would be a third module there. A provider that drives an external ACP agent would be `crates/provider/acp`.

### UI: components, stores, application

`miso-ui-components` and `miso-ui-store` do not know each other. Only `miso-ui` sees both.

The stores move as they are. They already have state, named actions and Selectors. They have no subscriptions, because the UI reads them once per frame, and ADR-0014 rejected a generic `Store<S, A>`.

ADR-0014 and `src/ui/CONTEXT.md` call the stateful part a Component and say to avoid "View". tuirealm 4 says the opposite: `Component` is the reusable part, and `AppComponent` is the application-level wrapper that handles events. We follow tuirealm. New glossary entries:

> **Component**: A reusable part of the UI that draws its Props. It reads no Store and sends no Command. It may keep what drawing needs, such as a text cursor or cached rows, but no application state. _Avoid_: widget, View.
>
> **View**: A stateful part of the application's UI. It reads Stores through Selectors, handles events and draws with Components. _Avoid_: Component, screen (the Screen is what is shown and who has the keys).
>
> **Props**: The typed value a Component draws. A Selector produces it for a View, which passes it on.

ADR-0014's decision stands, so it gets an amendment:

> **Amendment: Component and View.** What this ADR calls a component is now a View: state ownership, Selectors, `Memo`, stores and the frame tick apply to Views unchanged. Component now means the reusable part that draws Props, as in tuirealm.

The rename is its own PR, before any crate moves, in two commits so git follows the files:

1. `ui/views`, `ui/component` and `ui/theme` become `ui/components`.
2. `ui/realm/components` becomes `ui/views`.

The same PR updates the UI glossary, ADR-0014, `docs/ui-architecture.md`, the matching bullet in `AGENTS.md` and the miso-development skill. Older specs stay as written.

Much of today's drawing code is functions from Props to lines that know Sessions and tool calls. It moves as it is. A piece becomes a generic Component only when a second View needs it.

### Imports to cut first

A scan of production code against this layout found about 45 items that point the wrong way.

| Today | Fix |
|---|---|
| core, client and acp use `Seq`, `LogLine`, `ListedSession`, `SessionUpdate`, `stored_model` | move these types to core; reading and writing logs stays in `miso-session` |
| core uses `ProviderError`, token and cost types and `CredentialStatus`; the UI uses `Readiness` | move to core with `Provider` |
| config uses request-field constants and `ReasoningField` | move to core |
| `Command::Reload` carries `RootReload`, which holds the sandbox | move `Command`, the in-process envelope, to `miso-agent`; `Action`, which goes on the wire, stays in core |
| `projection` takes a `ToolRegistry` | take the eligible tool definitions instead; `ReadArguments` moves to core; its test registries move to a crate that sees the tools |
| `AgentDefinition::resolve` builds a child's `ToolRegistry` | move `resolve` and `ChildSettings` to `miso-agent`; parsing stays in core |
| the agent uses `Replica` | move it to core |
| the test-only feed driver uses `Snapshot` and `Update` | `miso-client` becomes a dev-dependency of `miso-agent` |
| drawing code uses `TurnSummary`, `SessionTurns` and `CurrentRun` from `store/turn.rs` | move these derived types to core; store access stays in `miso-ui-store` |
| the UI Store resolves `UiTheme` | the store holds a `ThemeName` from core; components turn it into colours |
| the UI Store holds `StreamSection`, which caches rendered lines | move it to `miso-ui`, which commits it each frame |
| the UI Store holds `Verbosity`, `ExitConfirmation`, `CopyOutcome` and the transcript `Position` | plain values: move to core or `miso-ui-store` by who reads them |
| `client` uses `daemon::SOCKET_FILE` | move it to `miso-client` |
| the banner uses `LoadWarning` and `SandboxStatus` | pass them as Props |
| acp uses `WorkspaceResolver` | move it to core with `ProtectedPaths` |

## API Design

No external API changes. These are the interfaces between crates.

A seam gets a public trait when behaviour varies there: at least two adapters, counting a test fake that replaces something external. The trait lives with its consumer or in core, never with an implementation.

| Trait | Lives in | Adapters | Status |
|---|---|---|---|
| `Provider`: stream a call, decide | core | OpenAI, OpenRouter, configured, Claude Agent, test fakes | exists |
| `Providers`: get a provider by id, list credential statuses | core | `ProviderPool` in `miso-daemon`, test fakes | new |
| `Tool`: definition, execute | core | built-in tools, MCP tools, the subagent tool | exists |
| `McpCaller`: call one server's tool | tools | the loop's server handle, test fakes | exists |
| `ReviewResolver`: the Decision Model and its provider | tools | the loop's `AutoApproval`, a test fake | exists |
| `DaemonConnection`: send, drain, reconnect | ui-store | the socket adapter in `miso`, a test fake | exists |
| `MisoTerminal`: draw and terminal modes | ui | the real terminal, a test terminal | exists |

`Providers` replaces the closures inside `ProviderSwitch` and the loop's use of `ProviderPool` and `ActiveProvider`. With it `miso-agent` depends on no provider crate. `Provider` returns `impl Future`, so it cannot be a trait object; `Providers` names its provider as an associated type, and the loop stays generic over it as today.

With only one implementation, a crate offers a few concrete types. A trait there would only copy their methods.

| Crate | Public surface |
|---|---|
| `miso-session` | open or start a `LiveSession`; `FeedHandle` to attach; `SessionStore` to list and find |
| `miso-tools` | build a registry from limits, workspace and sandbox; run calls through the `Scheduler` |
| `miso-agent` | one entry point: a root's spec in, a handle out |
| `miso-client` | wire messages and the socket client |
| `miso-ui-components` | Props types and what draws them, themes |
| `miso-ui-store` | the three stores, their actions and Selectors |
| `miso-daemon`, `miso-acp`, `miso-ui` | one run function each, with its options and error |

Rules:

- `lib.rs` keeps modules private and lists what is public. `unreachable_pub` is on.
- Service libraries stay hidden: `rmcp` in tools, the ACP SDK in acp, `reqwest` in the HTTP provider.
- Core holds data types and pure rules, with no orchestration. Its surface is wide because it is the shared vocabulary.
- Core and `miso-client` never read the build commit. The binary reads it and passes the build id in.
- All `miso-*` crates inherit one workspace version, since the Client and Daemon compare it.
- Shared test helpers sit behind a `test-support` feature, enabled only from dev-dependencies. A test that needs two crates moves to the one that sees both.

## Data Model

No changes. Session Logs, `miso.toml`, `auth.json` and the wire format stay byte-compatible, and the existing golden tests move with their code.

## Delivery

Each step cuts its own wrong-way imports before it moves files.

0. Record baseline timings. Move the build id. Rename Component and View.
1. `miso-core`
2. `miso-client`, then `miso-ui-components`, `miso-ui-store` and `miso-ui`
3. The `Providers` trait, then `miso-provider-http` and `miso-provider-claude`
4. `miso-session`, `miso-tools`, `miso-agent`
5. `miso-daemon` and `miso-acp`; what remains is the binary

Time the loop after each step. Stop early if it is fast enough.

A new ADR records the crate layout and reverses miso-xrq5. ADR-0008, `AGENTS.md`, the miso-development skill and the `CONTEXT.md` locations change with the code they describe.

**Checks for each PR**

- `make lint` and `make test` pass, sandbox tests included, and the test count does not drop.
- `tests/daemon.rs` passes. `miso` starts, runs a turn and resumes an older Session.
- `cargo tree` matches the "May import" column.
- `cargo install --path .` and the release workflow still work.
- Timings are the median of three: a one-line edit in the UI, the agent, a provider and core, each followed by that crate's tests; and a first build in a new worktree.

## Trade-offs

**Alternatives**

- *Three crates (core, ui, the rest).* Least work, but an agent edit would still compile about 128k lines.
- *One crate per vendor.* `openrouter` would be under 1k lines, and most of the code is shared HTTP clients.
- *Drawing code and stateful Views in one crate.* Fewer crates, but about 65k lines.
- *A trait in front of every crate.* `LiveSession` and the loop have one implementation each, so the trait would add an interface without hiding anything.

**Known limits**

- An edit in core rebuilds everything. Core must stay stable.
- A full `miso` build after an edit still rebuilds the crates above it.
- `pub(crate)` no longer spans the codebase, so some items become `pub`.
- About two thirds of `miso-agent` is loop tests, so an agent edit gains less than a UI edit.

## Open Questions

None block planning. The baseline timings in step 0 decide how far the later steps go.
