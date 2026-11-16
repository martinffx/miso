# Agent Daemon

Spec 3 of 5 for [ADR-0015](../../adr/0015-agent-daemon-and-client-protocol.md) (epic miso-qk46). It builds on [Per-Session Context](../2026-11-13-per-session-context/design.md) (spec 1) and [Session Log](../2026-11-15-session-log/design.md) (spec 2).

| Spec | Scope | Gate |
|---|---|---|
| 1 | Per-Session Context | none (merged) |
| 2 | Session Log: event-sourced Session, request ids, attach API | log ungated; attach behind `daemon` |
| 3 (this) | Daemon: process, WebSocket JSON-RPC protocol, lock, auto-start, idle exit, hard restart, Prompt Timeout, continuing a cut-off turn | `daemon`; Prompt Timeout ungated |
| 4 | TUI as a Client: a read-only window of each Session over the protocol | `daemon` |
| 5 | `miso acp`: stdio proxy from ACP to the daemon | `daemon` |
| – | Flip the default, then delete the in-process path and the feature (miso-qk46.8) | Inline Plans |

Each spec is one PR to `main`, merged with rebase. CI lints and tests both builds.

## Problem

- **Turns die with the terminal.** The Agent loop runs inside the `miso` process that draws the TUI (`src/app.rs:261-298`). Closing the terminal ends the turn.
- **Only one interface can drive a Session.** Nothing else, such as an editor, can attach to a running Session, and two terminals cannot share one.
- **One process is tied to one Session.** It handles one Session and one Workspace Root, so every Project needs its own process.
- **Pending decisions wait forever.** A call awaiting approval, or a question, blocks its turn until someone answers. ADR-0015 needs a Prompt Timeout once no Client may be attached (`src/agent/CONTEXT.md:126-127` defines the term; nothing implements it).
- **A crash leaves the turn stopped.** Recovery marks a cut-off turn Interrupted and waits for the user. ADR-0015's crash-only daemon continues it instead.
- **Who has the problem:** everyone who wants turns to outlive the terminal, and specs 4 and 5, which need a daemon to connect to.

## Scope

**In scope**
- `miso daemon`: one daemon per user, hosting Live Sessions from any Project.
- The protocol: JSON-RPC 2.0 over WebSocket, carrying spec 2's events, deltas, attach and requests.
- The listener: localhost TCP with a per-start token in a user-only endpoint file.
- Lifecycle:
  - a single-instance lock;
  - Clients start the daemon;
  - idle exit;
  - a hard restart on a version mismatch;
  - reopening Sessions that had a running turn.
- Prompt Timeout, in both builds.
- Continuing a cut-off turn after a crash or restart, in the daemon build, at most 3 times in a row.
- Live config reload from miso.toml.
- A Client's environment replacing a reopened Session's environment when that Client attaches.
- A test Client (`daemon::client`) that drives all of this over a real WebSocket.

**Out of scope**
- The TUI as a Client (spec 4); the in-process TUI is unchanged.
- `miso acp` (spec 5).
- Browser Clients, TLS, and remote (non-localhost) access.
- Making `daemon` the default, and deleting the shared-memory path.

## User Stories

- **US-1 (must) Turns outlive the Client.** Given a turn started by a Client, when the Client disconnects, then the turn runs to completion, and a Client that attaches later sees it.
- **US-2 (must) Clients start the daemon.**
  - Given no daemon, when a Client connects, then a daemon is started and the Client is connected within 5 s.
  - Given two Clients starting at once, then exactly one daemon runs.
- **US-3 (must) Several Clients share a Session.**
  - Given two Clients attached to one Session, then both receive the same numbered events and deltas.
  - When both answer one approval, the first decision wins and the second gets `Rejected`.
- **US-4 (must) Reconnecting loses nothing.** Given a Client that disconnects and reattaches with its last seq, then it receives exactly the events it missed.
- **US-5 (must) The daemon exits when idle.** Given no Clients and no running turn for 5 minutes, then the daemon exits. A running turn keeps it alive.
- **US-6 (must) Upgrades restart the daemon, and turns continue.**
  - Given a daemon of another version, when a Client connects, then the old daemon is replaced.
  - Every Session on the running-turn list is reopened and its interrupted turn continues, up to 3 consecutive restarts.
- **US-7 (must) Unanswered prompts time out.** Given an approval or question unanswered for 10 minutes (configurable), then the turn stops and the call settles Timed Out, never Denied. This holds in both builds.
- **US-8 (must) Only the user's Clients connect.**
  - A connection without the token from `daemon.json` is refused.
  - `daemon.json` and its directory are readable only by the user.
- **US-9 (must) Config edits apply to live Sessions.** Given an edit to miso.toml, then live Sessions use it from their next provider call or permission check. An invalid file is ignored with a log line.
- **US-10 (must) One daemon serves many Projects.** Given Sessions from two Projects, then each runs with its own Workspace Root, Project Context and Client Environment.
- **US-11 (must) Nothing changes without the `daemon` feature,** apart from the Prompt Timeout.

## Constraints

- **ADR-0015** fixes the shape of all of this:
  - crash-only, with one recovery path;
  - one daemon, many Clients, no shared memory;
  - Clients start the daemon;
  - idle exit;
  - hard restart on upgrade;
  - one writer per Session;
  - targeted requests, where the first decision wins;
  - retry-safe request ids;
  - the Prompt Timeout stops the turn and settles Timed Out, never Denied;
  - no terminal concepts in the protocol.
- **Spec 2:** the daemon carries the log's `LogLine`s, `LiveDelta`s, `Attachment` and `Command::Request` as they are. One writer per Session is the log's `flock`.
- **Spec 1:** each Live Session is built by `resolve_startup` from its own origin and Client Environment. The environment is never stored.
- **ADR-0008:** the daemon is an edge around the Agent. The Agent loop is reused, and nothing in `agent` imports `daemon`.
- **ADR-0002:** private permissions. Runtime files are 0600 in a 0700 directory.
- **Rollout:** everything under `src/daemon/` is `#[cfg(feature = "daemon")]`. The Prompt Timeout is Agent behaviour and is not gated.

## Context

### How others expose their agent

| | Default | Transport | Updates | Resume | Auth |
|---|---|---|---|---|---|
| opencode | in-process Worker; HTTP only with `--port` or `opencode serve` (port 4096) | REST for actions | one SSE stream (`GET /event`) | none: no seq on frames, no `Last-Event-ID`; the web app refetches everything | none |
| codex app-server | stdio | JSON-RPC (no `"jsonrpc"` field) over stdio, a Unix socket or WebSocket | notifications per item and delta | `thread/resume`: snapshot + subscribe, no offset | connection-scoped |

Miso takes JSON-RPC over WebSocket. Its updates carry spec 2's sequence numbers, so a Client resumes from its last seq rather than refetching.

### Research

| Concern | Existing solution | Decision | Current requirement |
|---|---|---|---|
| Running a Session | `MisoAgent::new` + `spawn` (`src/app.rs:196-298`), one per process | reuse: one per Live Session in the daemon | US-1, US-10 |
| Building a Session's context | `startup::resolve_startup` (`src/startup.rs`), `ClientEnv::capture` in `main` (`src/main.rs:312`) | reuse per `session/open`, with the Client's cwd and env | US-10 |
| Commands and replies | `Command` (`src/agent/protocol.rs:53-97`); spec 2's `Command::Request` and `Reply` | reuse as the `session/request` payload | US-3 |
| Attach | spec 2's `LiveSession::attach(since)` | reuse as `session/open` and `session/attach` | US-3, US-4 |
| Process lock | spec 2's `flock` via `libc` | reuse for `daemon.lock` | US-2 |
| CLI | `src/cli.rs` (`Run`, `Continue`, `Resume`, `auth`) | modify: add `daemon` (feature-gated) | US-2 |
| XDG paths | `config::log_path` (state), `config_path` | modify: add a runtime-dir helper | US-2, US-8 |
| Pending decisions | `AwaitingApproval` / `Asked`; cancel settles `Clearance::Unanswered` (`src/agent/types/tool_item.rs:439`) | modify: a timer settles them the same way | US-7 |
| Recovery | `recover_open_tool_response_turns` (`src/agent/types.rs:1566`) marks turns Interrupted; nothing continues them (`has_user_turn_provider_start`, `src/agent/loop_task.rs:2755-2759`) | modify: continue on reopen in the daemon | US-6 |
| Config | read once in `main` (`Config::load_with_state_from`, `src/config.rs:517`); the root publishes `ConfigState` (`src/agent/types/live.rs:131-145`); `Command::SetSetting` saves one setting (`src/agent/loop_task.rs:2810-2924`); `ShellPermissions` holds config rules as a fixed `Arc` (`src/agent/shell_permissions.rs:278`, built at `src/app.rs:221-226`); `SettingKey::ShellRules` applies only on restart (`src/config/settings.rs:104-116`) | modify: `Command::ReloadConfig` | US-9 |
| Shell environment | `ShellTool` holds `ClientEnv` by value (`src/agent/tools/shell.rs:28-33`, built at `src/app.rs:247-257`) | modify: a shared handle | US-6 |
| WebSocket | none | new: `tokio-tungstenite` and tokio `net`, behind `daemon` | US-1–US-4 |

### Gotchas

- The tokio dependency has no `net` feature today (`Cargo.toml:17`).
- macOS sets no `XDG_RUNTIME_DIR`.
- `auth.json` OAuth refresh is guarded only in-process. Once the daemon is the only process using providers, that is enough.
- Subagent children run inside their root's Live Session and need no hosting of their own.

## Architecture

All of `src/daemon/` is `#[cfg(feature = "daemon")]`.

### `daemon::endpoint` (shared by daemon and Clients)

- **Runtime directory:** `$XDG_RUNTIME_DIR/miso`, else `$XDG_STATE_HOME/miso/run` (`~/.local/state/miso/run`). Created 0700; a symlink or a wrong owner is refused.
- **`daemon.lock`:** an exclusive `flock` held for the daemon's life.
- **`daemon.json`:** `{port, token, version, pid}`, 0600, written by temp file and rename after the listener is bound. The token is two v4 Uuids, fresh per start.

### `daemon::client` (used by the test Client now, by specs 4 and 5 later)

`connect_or_spawn()`:
1. Read `daemon.json`, connect to `ws://127.0.0.1:<port>`, and send `initialize` with the token.
2. If the file is missing or the connection fails, spawn `miso daemon` detached (`setsid`, stdio to `/dev/null`, logging to miso.log), then poll for `daemon.json` and connect for up to 5 s.
3. On `VersionMismatch`, send the old pid SIGTERM, wait 2 s, send SIGKILL, then go to step 2.

Two Clients racing both spawn. The loser's daemon fails to take the lock and exits, and both Clients connect to the winner.

### `daemon::server` (`miso daemon`)

- Takes the lock, or exits quietly if another daemon holds it. Binds `127.0.0.1:0`, writes `daemon.json`, then reopens the running-turn list (see host).
- **Accept loop:** one `connection` task per WebSocket.
- **Idle timer:** when no Client is connected and no Session has a running turn for 5 minutes, it exits.
- **Config watcher:** polls miso.toml's mtime every 2 s. On a change it parses the file into `SavedDefaults` and sends `Command::ReloadConfig` to every Live Session. A `SetSetting` save from any Session is picked up the same way. An invalid file is logged and the last good config kept.
- **Running-turn list:** `$XDG_STATE_HOME/miso/live-sessions.json`, holding `[{session_id, project_key}]` (0600, atomic rewrite), updated when a hosted Session's turn starts or ends.
- **SIGTERM:** drops every Live Session. Their log writers flush, as spec 2's Drop does, and the process exits. A SIGKILL is just a crash.

### `daemon::host` (Session Host registry)

- `open(mode, cwd, env)`:
  1. builds the Session with spec 1's `resolve_startup` from `cwd` and the given `ClientEnv`, then today's `MisoAgent::new` and `spawn`;
  2. registers `session_id → {command sender, LiveSession attach handle, attached Clients, turn running}`.

  Opening a Session that is already hosted joins it instead of starting a second one. A Session held by another process fails with `SessionLocked` (spec 2).
- **Turn running:** derived from the published Session. It drives the running-turn list and the idle timer.
- **Dropping a Session:** a Session with no attached Clients and no running turn is dropped after the idle grace, which releases its log lock.
- **Reopen on start:** for each entry in the running-turn list, the host resumes the Session with the daemon's own process environment. Its interrupted turn then continues (Agent changes below).
- **Attaching with an environment:** a Client that attaches with an environment sends `Command::SetClientEnv`. The Session uses it from its next tool call.

### `daemon::connection` (one task per WebSocket)

- Every message before a successful `initialize` is rejected as `Unauthorized`, and the connection is closed after the error. `initialize` checks the token (constant-time compare) and the Client version.
- It dispatches `session/open`, `session/attach`, `session/detach` and `session/request` to the host.
- **Forwarders:** one per attached Session forwards that Session's broadcast in order as `session/update` and `session/delta`. A lagged receiver sends `session/gap` and stops forwarding until the Client attaches again.
- **Requests:** a `session/request` becomes spec 2's `Command::Request{request_id, reply, command}`. The reply (accepted seqs or a rejection) is the JSON-RPC result. A retry with the same `request_id` gets the original reply (spec 2).

### `daemon::wire`

JSON-RPC envelope and method types (see API Design). They wrap spec 2's types without new domain types, and carry no terminal concepts.

### Agent changes (not under `src/daemon/`)

- **Prompt Timeout (ungated):**
  - When a call enters AwaitingApproval or a question is Asked, the loop starts a timer of `tools.prompt_timeout_secs`, default 600.
  - On expiry it stops the turn the way `Cancel` does, so the waiting call settles with `Clearance::Unanswered`, recorded as Timed Out.
  - A decision before expiry cancels the timer. The clock runs whether or not a Client is attached.
- **Continuation (daemon build):**
  - The assistant turn header gains `continuations: u8`, logged through spec 2's `TurnUpserted`.
  - When a Session is reopened in the daemon and its last turn is Interrupted with `continuations < 3`, a decider increments the count and the loop starts a provider call. That call carries a continuation notice saying the previous call was cut off and its tools may or may not have run, so the model should check before repeating a write or command.
  - Recovery itself never executes a tool (ADR-0015).
- **Live config (daemon build):** `Command::ReloadConfig(SavedDefaults)`. The loop replaces the published `ConfigState`'s `saved` (env locks and path unchanged) and the config Permission Rules in `ShellPermissions`, which become a watch value like the Session Rules. A new rule applies from the next permission check and also clears an approval already waiting. Model, effort, mode and Session Rules are untouched; the rest is only republished for the Config Panel. In the daemon build `SettingKey::ShellRules` no longer applies only on restart.
- **Live environment (daemon build):** `ShellTool` reads `ClientEnv` and its shell through a shared handle that `Command::SetClientEnv` replaces. A Shell Call already running keeps the environment it started with.

### Test seams

- **End-to-end:** an in-process daemon (server, host and connections) on a temp runtime dir and temp store, with a fake provider. The test Client drives it over a real WebSocket, covering US-1, US-3, US-4, US-8, US-9 and US-10.
- **Lifecycle:** spawn through a seam (`Spawner`) so tests can count spawns. The race test starts two in-process daemons on one runtime dir; idle exit runs on tokio paused time; the version-mismatch replacement is tested with a fake old daemon.
- **Reopen and continuation:** write a running-turn list and an interrupted log, start the daemon, and assert one continuation call with the notice. Then simulate three crashes and assert the turn stays Interrupted.
- **Prompt Timeout:** `LoopHarness` on tokio paused time, in the default build.
- **Wire:** serde round trips for every method, result, notification and error.

## API Design

JSON-RPC 2.0 over WebSocket, one text frame per message, on `ws://127.0.0.1:<port>`.

### Client → daemon requests

| Method | Params | Result |
|---|---|---|
| `initialize` | `{token, client: {name, version}}` | `{daemon_version, protocol: 1}`. Must be first. |
| `session/open` | `{mode: "new" \| "continue" \| {"resume": session_id}, cwd, env}` | `{session_id, seq, session}`: opens or joins the Live Session and attaches with a snapshot |
| `session/attach` | `{session_id, since?, env?}` | `{start: {"snapshot": {seq, session}} \| {"events": [LogLine]}}` |
| `session/detach` | `{session_id}` | `{}` |
| `session/request` | `{session_id, request_id, command}` | `{"accepted": {first_seq, last_seq}} \| {"rejected": Rejection}` |

### Daemon → Client notifications

- `session/update {session_id, lines: [LogLine]}`
- `session/delta {session_id, after_seq, delta: LiveDelta}`
- `session/gap {session_id}`: attach again with your last seq.

### Errors

| Code | Meaning |
|---|---|
| -32001 | Unauthorized: bad or missing token, or a call before `initialize` |
| -32002 | VersionMismatch: the Client replaces the daemon |
| -32010 | SessionLocked: another process holds the Session's log |
| -32011 | SessionNotFound |
| -32012 | NoStoredSessionForWorkspaceRoot (`continue` found nothing) |
| -32602 | Invalid params |

### Encoding

- `cwd` and `env` are strings. Non-UTF-8 OS strings use the `unix-bytes:<hex>` escape that stored origins use.
- `command` is a Session-changing `Command` serialised.
- `LogLine`, `LiveDelta`, `Rejection` and the snapshot `session` use spec 2's serde forms.

## Data Model

- **`daemon.json`:** `{"port": u16, "token": "<hex>", "version": "<crate version>", "pid": u32}`, 0600, in the runtime directory.
- **`daemon.lock`:** empty, `flock`ed, in the runtime directory.
- **`live-sessions.json`:** `[{"session_id": "<uuid>", "project_key": "<key>"}]`, 0600, in `$XDG_STATE_HOME/miso`. It survives a reboot, so a turn running at shutdown continues after the next daemon start.
- **Assistant turn header:** gains `continuations: u8`, serde default 0.
- **Config:** `[tools] prompt_timeout_secs = 600`.

## Terminology

These are new terms. `CONTEXT.md` is updated when the code lands.
- **Agent Daemon:** the long-running `miso daemon` process that hosts Live Sessions for every Client of one user.
- **Client:** a process attached to the daemon over the protocol (the test Client now, the TUI and `miso acp` later).
- **Session Host:** the daemon's registry of Live Sessions and their attached Clients.
- **Running-Turn List:** the Sessions the daemon reopens and continues after a restart.
- **Continuation:** a fresh provider call that resumes an interrupted turn after a crash or restart.

These existing terms are used as already defined: **Prompt Timeout**, **Timed Out**.

## Trade-offs

- **TCP + token rather than a Unix socket:** a browser can connect later, but the token file is the only guard. A leaked token gives full Agent control to any local process. Mitigated by 0600 files in a 0700 directory and a fresh token per start.
- **One process for every Session:** a hard crash in one Session stops them all. Crash-only recovery and Continuation bring the cut-off turns back. A per-Session worker process was rejected as much more machinery.
- **Continuation repeats work:** a rule-allowed Shell Call cut off by a crash may run again if the model repeats it (ADR-0015 accepts this). The cap of 3 consecutive restarts stops a crash loop.
- **Environment after a restart:** a continued turn runs with the spawning Client's environment until a Client attaches with its own. If those differ from the original Client's, the continued turn sees different variables.
- **Live config reload:** a permission rule change applies mid-turn from the next check. That is safer than a stale allow, but a turn's rules can change while it runs.
- **Prompt Timeout in both builds:** a user who steps away from the in-process TUI for 10 minutes returns to a stopped turn. Raise `prompt_timeout_secs` to avoid that.
- **Polling miso.toml every 2 s:** no new dependency, at the cost of up to 2 s latency and a stat call per poll.
- **Updates per Client:** each attached Session's updates are serialised once per Client; nothing is shared across Clients. Fine at local scale.

## Open Questions

None blocking.
- Spec 4 decides the TUI's read-only window and how its UI Store state maps to requests.
- Spec 5 maps ACP to these methods.
