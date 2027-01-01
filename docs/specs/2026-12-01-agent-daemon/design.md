# Agent Daemon and the TUI as a Client

Spec 3 of 4 for [ADR-0015](../../adr/0015-agent-daemon-and-client-protocol.md) (epic miso-qk46). Spec 1 was [Per-Session Context](../2026-11-13-per-session-context/design.md), spec 2 [Session Log](../2026-11-15-session-log/design.md). It builds on [Delete the Model](../2026-11-27-model-god-object/design.md), which made the Agent Store the UI's whole agent client.

> Note (2026-12): the `daemon` Cargo feature and the in-process build are removed; the daemon is the only build. References below to the feature or the in-process build are historical.

## Problem

- **The UI and the Agent share one process.** The TUI reads the Agent's Session through an in-memory `watch` (`SessionView`), so turns die with the terminal, one process serves one Session, and nothing else can drive the Agent (ADR-0015 Context).
- **One-off outcomes ride on shared memory.** Submission results, prompt failures and preparation failures reach the UI as `LiveState` slots spotted by id, `Arc` pointer and epoch cursors (`src/ui/realm/steps.rs:118,144,160`, `src/ui/store/agent/prompts.rs:102-134`). None of that crosses a socket.
- **Refusals are reported as success.** About fifteen refusal sites write only to live state, so their request replies `Accepted` with an empty range (qk46.39; e.g. `agent_loop.rs:913` `send_error`, `prompt_decisions.rs:84,110`, `agent_loop/submission.rs:71,147`).
- **Who has it:** every user (turns outliving the terminal, several terminals on one Session), and spec 4 (`miso acp`), which needs a daemon to proxy to.

## Scope

**In scope** (the daemon, protocol and Client sit behind the Cargo feature `daemon`; without it Miso runs in-process as today. Replies and Live Changes apply to both builds.) _(Superseded: the daemon is on by default.)_
- `miso daemon`: one per user, single-instance lock, auto-started by Clients, idle exit, hard restart on a version mismatch. _(Superseded in P5: see Explicit upgrades.)_
- Socket at `$XDG_RUNTIME_DIR/miso/daemon.sock`, else `$XDG_STATE_HOME/miso/`, else `~/.local/state/miso/`, in a 0700 directory.
- Newline-delimited JSON-RPC 2.0 protocol whose messages are Miso's internal ones, serialised: requests are `Action`s in the `Command::Request` envelope, updates are Session Events, Live Deltas and Live Changes, replies are `Reply`. Open/resume/attach a Session; Session-changing requests carry a Request Id.
- The agent loop emits live-state changes as Live Changes instead of writing `LiveState` fields.
- The TUI's Agent Store gains a socket transport holding Session copies folded with the shared `fold` (each committed line, validated once per batch), `stream` and `apply_live`; reconnect, re-attach for a snapshot, retry with the same Request Id.
- One-off outcomes become typed replies in both builds; the outcome slots and their id, `Arc` and epoch cursors are deleted.
- The daemon serves everything the TUI reads outside the Session: file search, the git probe, and the startup catalogs (skills, agents, modes, permission overview).
- Fixes: qk46.31 (suspended-id retry), qk46.36 (child replies on effect), qk46.38 (one envelope shape), qk46.39 (refusals as `Rejected`).
- Several root Sessions in one daemon process, and a Config Owner (qk46.28).

**Out of scope**
- `miso acp` (spec 4). Prompt Timeout and continuing a cut-off turn after a crash (separate small spec). Remote attach (later, over SSH). Deleting `SessionView` and the in-process path (qk46.8). Attach scalability (qk46.37).

**Delivery:** four stacked PRs, each green on `make lint` and `make test` in both builds:
1. **Replies and Live Changes** (no feature gate): `LiveChange` emitted by the loop; outcomes as replies in both builds; one request envelope; qk46.31, .36, .39.
2. **Protocol and server, in-process** (`daemon`): wire serde, the server over `tokio::io::duplex`, the multi-root host and the Config Owner (qk46.28).
3. **Daemon process and TUI Client** (`daemon`): `miso daemon`, lock, socket, auto-start, version restart, idle exit; the Client and the Agent Store's remote transport.
4. **Daemon services** (`daemon`): file search, git probe and startup catalogs served by the daemon.

## User Stories

- **US-1 (must) A turn outlives the terminal.** Given a running turn, when the TUI exits or crashes, the turn keeps running in the daemon; `miso --resume <id>` or `--continue` attaches and shows it live.
- **US-2 (must) The daemon starts itself, once.** Given no daemon, `miso` starts one detached and connects; two `miso`s starting at once end with one daemon. `miso daemon` runs it in the foreground.
- **US-3 (must) The daemon exits when idle.** With no Client attached and nothing executing (no provider call, no running tool), it exits after the Idle Grace (5 minutes). A turn parked on an approval or question does not keep it alive; it recovers by the existing rules on the next open.
- **US-4 (must) A new version replaces the old daemon.** A Client finding a daemon of another version on its first connect stops it and starts its own; cut-off turns recover by the existing rules (Cancelled/Interrupted, no tool reruns). On a reconnect, a mismatch is shown as "Miso was upgraded; restart" and the Client stops retrying, so two versions never take turns killing each other's daemon. _(Superseded in P5: see Explicit upgrades.)_
- **US-5 (must) Two Clients share one Session.** Each sees the other's prompts, turns and decisions; the first decision on an approval wins, the second gets `Rejected` (target changed). Text restored by a Cancel goes back only into the Composer of the Client that cancelled.
- **US-5a (must) `/clear` detaches only the caller.** Given two Clients on one Session, when one runs `/clear`, then it gets a fresh Session and the other stays on the old one, whose turn keeps running. The in-process build keeps today's `/clear`.
- **US-6 (must) Reconnect and retry are safe.** When the socket drops, the TUI reconnects with backoff, sends `hello`, opens the Session again with `open{Resume}`, attaches for a snapshot, and retries any unanswered request with the same Request Id; nothing happens twice (see `/clear` in API Design). A retried `Cancel` names its turn, so once finished work follows its turn, a retried `Cancel` changes nothing. A reconnect never starts a Daemon: when none is listening the TUI shows "the daemon stopped; run miso again" and stops retrying. _(Superseded in P5: see Explicit upgrades.)_
- **US-7 (must) Every Session-changing request gets one typed reply:** `Accepted`, `Rejected{reason}` or `Failed`. A refusal is never `Accepted` (qk46.39); a child-addressed request is answered once it took effect (qk46.36); a retried suspended request is answered once (qk46.31).
- **US-8 (must) One daemon serves several Projects.** Sessions from different Workspace Roots run side by side with their own context and Client environment; a `/config` save in one is seen by all (qk46.28).
- **US-9 (must) The TUI behaves as today on the daemon build:** file references, git status, pickers, Config, Permissions, inspector, interrupts and restorations, served by the daemon.
- **US-10 (must) The in-process build is unchanged in behaviour.** Without the `daemon` feature Miso runs in-process; both builds pass `make lint` and `make test`. _(Superseded: the daemon is on by default.)_

## Constraints

- ADR-0015: crash-only; one writer per Session; targeted requests; first decision wins; retries safe by Request Id; no terminal concepts in the protocol.
- ADR-0003: parse wire input once at the edge into typed messages.
- ADR-0008: the UI never imports providers. ADR-0015 is amended: the UI keeps importing the shared Session model (`Session`, `SessionEvent`, `LiveDelta`, `LiveChange`, `fold`/`validate_folded`/`stream`/`apply_live`).
- ADR-0012/0014: copy-on-write Sessions, `Same`-gated steps, leaf stores (no store calls another), pull-based 16 ms frame.
- ADR-0002: 0700 directories, 0600 files, symlinks refused.
- ADR-0007: TUI only; local only.
- Gates: `make lint` and `make test` cover the default build and `--all-features`; CI runs both. _(Superseded: the daemon is on by default.)_

## Context

### How others do it

| | Process | Transport | Client state | Versions | _(Superseded in P5: see Explicit upgrades.)_
|---|---|---|---|---|
| herdr | one `herdr server`; probes the socket instead of using a lock file; does not exit when clients leave | local socket, length-prefixed bincode; a second JSON API socket; remote only over SSH | snapshot (boot id + revision) then stream | exact protocol version, rejected otherwise; live handoff on upgrade |
| codex | app-server, in-process, stdio or WebSocket | JSON-RPC | snapshot + subscribe | — |
| opencode | HTTP + SSE server, `opencode acp` adapter | HTTP | refetch | — |

### Research

| Concern | Existing solution | Decision | Current requirement |
|---|---|---|---|
| Agent client seam | `AgentStore` holds `SessionView` + `mpsc` sink, pins root per frame (`src/ui/store/agent.rs:102-167`); every Command goes through its actions (`agent.rs:179-211`, `agent/{submission,prompts,restorations}.rs`) | modify: a socket-backed Agent Store behind the same actions and selectors | TUI as a Client |
| Session copy on the Client | `Session::fold` / `validate_folded` / `stream` fold by id (spec 2) | reuse: the Client folds each committed line and validates once per batch (`update`, their one-event form, is test-only); the Session model is imported by both sides | Client holds a replica |
| Attach | `LiveSession::attach(since)` → snapshot or lines, then `SessionUpdate` broadcast (`src/agent/live_session/attach.rs:42-152`), daemon-gated, unused | reuse as the server's per-Session feed | Attach and follow |
| Request ids and replies | `begin_request`/`finish_request`, index rebuilt from the log (`live_session/requests.rs:60-190`); `Reply{Accepted,Rejected,Failed}` (`protocol.rs:67`) | modify: the JSON-RPC id is the Request Id; typed replies; the index tracks suspended ids (qk46.31) | Retries are safe |
| Envelope | `Request{SessionCommand}` and `SessionCommand{Request}` both accepted (`root_subagents.rs:271-292`) | modify: one wire shape (target Session id + Request Id at the envelope) | qk46.38 |
| Child-addressed requests | reply on delivery (`root_subagents.rs:298-337`, `subagents.rs:191`) | modify: reply when the child settles the request | qk46.36 |
| Refusals in live state | `send_error`, `refuse_reply`, `send_question_failed`, `record_submission(Err)`, `fail_child` (sites in qk46.39 list) | modify: each records a `Rejection`, so the reply says `Rejected` | qk46.39; replies replace slots |
| Submission outcome | `LiveState.submission` matched by awaiting id (`steps.rs:118,375-438`) | delete: the reply to `SubmitComposer` carries the outcome, in both builds | One-off outcomes as replies |
| Prompt failures | `LiveState.prompt_failures`, `Arc` cursor (`prompts.rs:102-134`, `steps.rs:463-498`) | delete: `Rejected` replies to `ToolApproval` / `QuestionResponse`, in both builds | as above |
| Preparation failures | `set_preparation_failures` after the request settles (`agent_loop/work.rs:86`), epoch cursor (`steps.rs:537-564`) | modify: a `LiveChange::PreparationFailed` tagged by submission id replaces the epoch | as above |
| Error, mode, config, children | `LiveState.{error,mode,config,children}` read by steps, Mode Line, Config Prompt, Agent Blocks (`steps.rs:515-532`, `agent.rs:82`, `config_prompt.rs:220`, `children.rs:176`) | new: `LiveChange` emitted by the loop at each `live_mut()` write site; children become their own Session feeds | Ongoing live state |
| Tool progress | `LiveDelta::ToolProgress` | reuse | Live output |
| UI-only protocol types | `UiPicker`, `Builtin`, `ProviderEntry` in `protocol.rs:203-238`; pure-UI builtins relayed through the Agent (`command/submission.rs:63`) | modify: pure-UI builtins (`/help`, `/model`, `/theme`, `/mode`, `/agents`, `/permissions`) resolve in the Client; agent-side ones (`/clear`, `/provider`, `/config`, `/quit`) return typed replies without terminal concepts | No terminal concepts on the wire |
| Wire serde | `SessionEvent`, `LogLine`, `Rejection`, `CallSettings` serde; `Command`, `Reply`, `LiveDelta`, `ToolProgress`, `LiveState`, `ConfigState`, `Setting`, `AgentError` are not | new: serde on the wire types only, parsed at the socket edge | Protocol |
| Startup | `main.rs:203-363` → `resolve_startup` (`startup.rs:49`) → `MisoApp`/`MisoAgent` (`app.rs:30-345`): one root per process | modify: daemon builds process-wide state once; each `open` resolves a `ProjectContext` from the Client's cwd and `ClientEnv` | Many Sessions per daemon |
| Process-wide vs per-Session | process: config, `ConfigState`, auth, `ProviderPool`, mode registry, tracing; per Session: `ProjectContext`, store, `ShellPermissions`, tool registry, `RootSubagents` | reuse the split; the Host is shared by the in-process build too, and the Config Owner, in the agent layer, holds the config every root publishes | qk46.28 |
| Env read in the daemon | `ClientEnv` used by shell (`shell.rs:594`); but API keys (`auth.rs:330`), provider statuses (`active_choice.rs:73`), env locks (`config.rs:503,518`), `~` (`workspace_scope.rs:52`) read the daemon's own env | modify: per-Session reads take the Session's Client Environment (`~` from the Client's `HOME`), in both builds; credentials stay process-wide from the daemon's env | Session owns its context |
| Shutdown | `LiveSession::closed()` when every `SessionView` drops (`live_session.rs:589`; selects at `agent_loop.rs:408`, `active_choice.rs:264`) | modify: a Live Session lives until its turn ends and no Client is attached; daemon-wide shutdown fans out | Turns outlive Clients; idle exit |
| Signals | `shutdown_on_signals`, `hard_exit` restore the terminal (`app.rs:309-358`) | modify: daemon handles SIGTERM/SIGHUP as a crash-only stop; terminal restore stays in the TUI | Crash-only |
| Instance lock | `flock_exclusive`, `holds_path`, permission helpers private to `session_store/log.rs:637-691`, `session_store.rs:196-253` | modify: lift to a shared module and reuse for the daemon lock | Single instance |
| Paths | config/log XDG resolvers in `config.rs:825-856`; no runtime dir | new: runtime-dir resolver with the state-dir fallback | Socket path |
| CLI | clap in `src/cli.rs:15-95` (`--continue`, `--resume`, `auth`) | modify: `#[cfg(feature="daemon")] Daemon` subcommand | `miso daemon` |
| Spawning | none detached; shell uses `process_wrap` kill-on-drop | new: Client self-execs `miso daemon` detached (`setsid`) when connect fails | Auto-start |
| Versions | `env!("CARGO_PKG_VERSION")`, no protocol check | new: a build id (version, git commit and a dirty marker, set by `build.rs`) in the handshake; mismatch kills and restarts the daemon | Hard restart | _(Superseded in P5: see Explicit upgrades.)_
| Logging | one `miso.log`, no pid/role (`main.rs:165-191`) | modify: tag lines with role and pid | Debugging two processes |
| Tokio features | no `net`; tokio-util only `rt` | modify: enable `net` (and `codec` for line framing) | Unix socket |
| File search | Picker-local `FileSearch` worker over cwd (`file_reference.rs:353-456`, `picker.rs:309-470`) | modify: scan runs in the daemon against the Session's root; ranking stays in the Client | Daemon serves everything |
| Git probe | Runtime thread `git_probe::probe` → `UiMsg::GitProbeFinished` (`git_probe.rs:63-95`, `run/git.rs`) | modify: a daemon request; result still lands through the background channel | as above |
| Startup catalogs | `StartupSelectionMetadata` (skills, modes, provider profile, model, cwd, permissions overview) + `AgentCatalog` (`run/startup.rs:11-40`, `app.rs:58-86`) | modify: returned by `open` | as above |
| Test seams | `LiveFixture` + `SessionView` fake the Agent (`store/test_support.rs`, `run/tests/harness.rs:524-596`); `tests/agent_loop` drives `run_agent_loop` with fake providers | modify: an in-process transport pair drives the protocol; existing harness kept for the in-process build | Test at the edges |

### Gotchas

- `TurnInputs` (`store/turn.rs:57-80`) reads `submission`, `prompt_failures` and `preparation_epoch` to lapse turn overrides and the interrupt hold; moving them to replies changes when an override lapses.
- The daemon is started by the first Client, so its own env (API keys, env locks) is that Client's env at start. Later Clients with different keys see the daemon's.
- On the daemon build `miso auth` and logout save the credential and then shut a running daemon down (probed without connecting, so the probe is not a Client), because the daemon keeps the credentials it resolved until it exits; the next Client starts one that reads the new ones. A failed or cancelled sign-in leaves the daemon alone.
- Config saves reply `Accepted` when queued, not when written (`config_saves.rs:111`).
- `LiveDelta` holds `SystemTime`; wire serde needs a fixed time format.
- Stream Section resize re-renders the committed prefix (`stream_section.rs:138-153`), so the Client copy keeps the whole Session, not a window.
- A restoration a Client first sees in a later Snapshot (recovery after it attached, or its own rejected file reference whose lines fell in a re-attach gap) stays hidden in that Client and pending in the Session.
- Releases never enable `daemon`, so the feature ships only to people building it. _(Superseded: the daemon is on by default.)_

## Architecture

1. **Shared Session model (`agent::types`, no IO).** `Session`, `SessionEvent`, `LiveDelta`, `fold`/`validate_folded`/`stream` (spec 2); a Client folds each line and validates once per batch, so `update` stays test-only. New `LiveChange` (mode, config, error, preparation failures, children), emitted with `SessionDraft::emit` instead of the ~15 `live_mut().set_x(..)` writes, applied by `Session::apply_live(&LiveChange)`, broadcast on the attach feed. One-off outcomes (submission result, prompt failures) leave `LiveState` and become the request's `Reply` in both builds; the Agent Store always sends `Request{id}`; the id/`Arc`/epoch cursors are deleted everywhere. The UI keeps importing these types (amends ADR-0015).
2. **Protocol (`src/protocol/`, no IO, `daemon` feature).** JSON-RPC 2.0 envelope and NDJSON framing; serde on `Command`, `Reply`, `LiveDelta`, `LiveChange` and payloads; Session-management requests (`hello`, `open`, `attach`, `files`, `git`). Parsed once at each edge.
3. **Daemon (`src/daemon/`, IO).** Host: process-wide state built once, shared with the in-process build (Config Owner, auth, `ProviderPool`, mode registry), instance lock (lifted `flock_exclusive`), socket, signals, idle timer. Sessions: registry of live roots, each running today's `agent_task_with_subagents` with a `ProjectContext` from the Client's cwd and `ClientEnv`. `open` joins a live root by id or starts one; a root goes Live → Closing → gone under one lock, and an `open` during Closing waits and reopens. A root with no Client closes from its own loop once it is idle (no provider call, queued request or executing work; a call parked on an approval or question does not count), through a handshake under the registry lock that marks it Closing. The server intercepts `/clear` and opens a fresh root for that Client only; it is not forwarded to the loop. When the caller held the old root's only seat, `/clear` shuts the old root down; another Client keeps it running. Feeds are reachable without a loop command: each `LiveSession` hands out a cloneable Feed Handle, and a child's feed is reached through the root's Feed Handle. Server: one task per connection; routes requests to the root's command channel with their Request Id; streams the root's attach feed and its children's, each child its own Session feed tagged by session id. Services: file search and git probe against the Session's root; ranking stays in the Client.
4. **Client (`src/client/`, IO).** Connect or spawn `miso daemon` detached on the first connect only; hello + version check, stop and respawn on a mismatch at first connect only (SIGTERM; after 5 s with the lock still held, greet again and SIGKILL only the same pid or a silent socket); a reader thread feeding a channel the Runtime drains per frame (Agent Store stays a leaf); a pending-request table retried with the same id after reconnect; backoff, then attach for a snapshot. A reconnect never starts a Daemon: when none is listening the TUI shows "the daemon stopped; run miso again" and stops retrying, and backoff applies only while a listening Daemon drops the handshake. _(Superseded in P5: see Explicit upgrades.)_
5. **Agent Store.** One store, two transports: in-process (`SessionView` + channel) and remote (Session copies per root and child, each committed line folded and the batch validated once). Actions and selectors keep their signatures; steps read outcomes from replies.
6. **Edges and tests.** Socket lines parsed into typed messages at server and Client. Protocol serde round trips; server over `tokio::io::duplex` with fake providers; Client against a fake server; Agent Store against a fake transport; a couple of end-to-end smoke tests spawning the daemon on a temp socket.

## API Design

### Requests, Client → daemon (JSON-RPC 2.0, one message per line)

| Method | Params | Result | Errors |
|---|---|---|---|
| `hello` | `{version}` | `{version}` | `VersionMismatch{daemon_version, pid}`: the Client sends SIGTERM to `pid`, waits for the instance lock to free, then spawns its own daemon | _(Superseded in P5: see Explicit upgrades.)_
| `open` | `{start: New \| Continue \| Resume{id}, cwd, env}` | `Opened{session_id, origin, catalogs}`; `catalogs` holds the Session's skills and agents, the modes, the permission overview and the model a Session starts with (its provider is the provider profile) | `NotFound`, `Corrupt`, `Io`, each carrying the open error's message so the Client prints the cause |
| `attach` | `{session_id}` (a peer's `since` is ignored: Live Changes are never logged, so `attach` always answers with a Snapshot) | `Snapshot{seq, session, live: [LiveChange], children: [{session_id, seq, session, live: [LiveChange]}]}`, always; then notifications. Right after it, each running tool's latest progress is sent as `session/update` `Delta{ToolProgress}` | `NotLive` |
| `request` | `{session_id, action: Action}`; the JSON-RPC `id` is the Request Id (a UUID) | `{"Reply":{..}}` | `NotLive` (no open root, or its loop has ended) |
| `files` | `{session_id}` (a peer's `query` is ignored; the Client ranks) | `[FileCandidate]` | — |
| `git` | `{session_id}` | `GitSnapshot?` | — |

Every call but `hello` needs `hello` first (`InvalidRequest`). A stream holds one root, and a second `open` replaces it and ends its follow; `attach` must name the open root, else `NotLive`; after `/clear` the Client attaches to the root the reply names; the Daemon deduplicates every request by id except `/clear`, which it deduplicates per stream only, so a retried `/clear` opens another fresh root; `files` needs the open root (`NotLive` otherwise), scans its Workspace Root and answers every file unranked (`query` is accepted and unused, as `since` is); `git` needs the open root too (`NotLive` otherwise), probes its Workspace Root under the Saved Default git timeout (as `files` scans do) and answers the Git Snapshot, or none when the probe timed out, so the Client keeps the one it has.

Results are externally tagged by type name (`{"Reply":{..}}`, `"Detached"`), so a response parses once at the edge; a result whose type does not match its pending method is a protocol fault. `catalogs` is typed (skills, agents, modes, the permission overview and the model), read from the opened Session's own Workspace Root and Launch Directory and never from the Client's directory; a resumed Session's stored model still wins over the catalogs' model; `files` is typed (`[FileReference]`: path, modified time, depth, hidden, changed in git) and so is `git` (`GitSnapshot?`: no branch, or a branch with an optional diff stat).

### Notifications, daemon → Client

`session/update{session_id, update}`, where `update` is:
- `Committed{lines: [LogLine]}`;
- `Delta{after_seq, delta: LiveDelta}`;
- `Live{after_seq, change: LiveChange}`: a Live Change from the root or a child, broadcast in order and never logged;
- `Closed`: the root stopped (a root left with no turns also has its log deleted); the Client opens it again with `open{Resume{id}}` (`NotFound` once a turnless log is gone), then attaches;
- `Lagged`: the Client attaches again for a snapshot. It always names the root, even when a child's feed lagged, because the Client recovers by attaching the root again.

A reply and the lines its request wrote travel separately: a Client may read `Accepted{seqs}` before those lines and folds them when they arrive.

### `Command`

- One envelope (qk46.38): `Command` is `Request{request_id, session_id, reply, action: Action}` or the in-process `Shutdown`. `Action` holds every other Agent Command and has no `Request` or `Shutdown`, so nesting is unrepresentable; `SessionCommand` and `Command::unenveloped` are deleted. `session_id: Uuid` is required: root actions name the root's id, which the Agent Store reads from its pinned root (or its view before the first pin). Every request gets one reply, including one that changes nothing. The in-process `ReplySender` is not serialised; on the wire the JSON-RPC id stands in for it.
- `Cancel{turn_id}` stops the active work: accepted when its turn is the latest, or when only User Turns and a running Assistant Turn followed it; otherwise `Rejected{TurnMoved}`.
- `SubmitComposer` is sent only for text the Agent acts on. Pure-UI built-ins (`/help`, `/model`, `/theme`, `/mode`, `/agents`, `/permissions`, a bare `/`) resolve in the Client.
- `Shutdown` stays in-process only.

### `Reply`

- `Accepted{seqs, outcome?}`, where `outcome` is `UserTurn`, `NewSession{session_id: Option<Uuid>}` (in-process `None`: the fresh Session arrives by publish; the daemon intercepts `/clear` and replies `Some(id)`, the root it opened for the caller), `Exit`, `Providers([ProviderStatus])` (`/provider`), `Config([ProviderStatus])` (`/config`) or `Restored{turn_ids}` (a Cancel that restored input; only its sender inserts it). Restorations from crash recovery carry no request and go to the first Client that acknowledges them.
- `Rejected{reason: Rejection}`. `Rejection` gains every qk46.39 case: unknown mode, config locked or missing, not idle, input too large, provider unavailable, switch in progress, child not waiting, turn moved, question refused or failed, unknown session (a request naming a Session the loop does not own changes nothing). Prompt failures are these `Rejected` replies to `ToolApproval` and `QuestionResponse`.
- `Failed{message}`: the request took effect in memory but its batch could not be appended to the Session Log, including a failed write to an earlier Session's log during `AcknowledgeRestoration`. A Client treats a `Failed` submission as accepted (the draft clears) and shows the message. A refused request is `Rejected` even when its line could not be logged.
- A reply is sent once the request's batch is appended to the Session Log writer, not after it syncs; a later write or sync failure is reported as the Session's live error and later requests are `Failed` (amends spec 2's reply-after-ack rule).
- `UiPicker` and `ProviderEntry` are deleted; `ProviderStatus` is plain data (kind, credential status, current).

### `LiveChange` (applied by `Session::apply_live`, never logged)

- `Mode(String)`
- `Config(ConfigState)`
- `Error(Option<AgentError>)`
- `PreparationFailed{submission_id, failures}`: tagged by the submission, so a repeated batch is still reported; replaces the epoch counter.
- `ChildStarted{session_id, delegation}`: the child's own feed follows on the same connection.
- `ChildEnded{session_id, outcome}`: the child's loop has finished; distinct from `Closed`, and the settled child stays listed.

`Snapshot.live` is built from the Session's `LiveState` (Mode, root-only Config, Error, PreparationFailed); children travel in `children`, not as `ChildStarted`.

### Errors

- Wire input that fails to parse is a JSON-RPC parse or invalid-params error and the stream stays open, except a line over 64 MiB or not UTF-8, which ends the stream; the Client reconnects.
- Departures from JSON-RPC 2.0: every Client message is a request and needs a UUID id (an id-less message gets `InvalidRequest`, never treated as a notification); ids are echoed in canonical form; params given as an array are read positionally; batches are not supported.
- Application errors share JSON-RPC code -32000, with the typed `ServerError` (e.g. `VersionMismatch`) in `error.data`.
- A follow whose child catch-up can neither attach the child's feed nor read its log ends with `Lagged`; at `attach`, a finished child whose log is unreadable is skipped with a warning, so the Session stays attachable.
- A dropped connection is a gap: the Client reconnects, sends `hello`, `open{Resume}`, then attaches again and retries its pending requests with their ids; a reconnect that finds no Daemon listening ends the Client and starts none.
- A Client that cannot reach or start the daemon shows the error and exits, as a failed startup does today.

## Data Model

- No Session Log schema or structure change, but `Rejection` gains variants serialised into existing `Rejected` lines, so a log written here can contain values a base build of the same format cannot read. Do not add a format marker (ADR-0006); that is the recorded decision.
- `LiveState` loses `submission`, `prompt_failures` and `preparation_epoch`. The root's `children` copies stay for the in-process build only, until qk46.8.
- Runtime files: `daemon.sock` and `daemon.lock` in the runtime directory (0700 directory, 0600 lock, symlinks refused). The lock is held for the daemon's life; a Client restarting a daemon waits on it.
- Versioning: an exact match on the build id, `CARGO_PKG_VERSION` + `+` + the git short commit, with `-dirty.<unix seconds the build script ran>` when the sources have local changes or new files (so two dirty builds of one commit differ) and `unknown` outside a repository (set by `build.rs`; the wire field stays `version`). Every build from source is version 0.1.0, so the commit is what tells a rebuilt binary from an older daemon. No separate protocol number, since any build change restarts the daemon. _(Superseded in P5: see Explicit upgrades.)_
- `miso.log` lines are tagged `role=tui|daemon` and `pid`.

## Terminology

Terms are defined in CONTEXT.md (Daemon, Build Id, Runtime Directory, Instance Lock, Idle Grace, Host, Session Registry, Attached, Client, Server, Protocol) and src/agent/CONTEXT.md (Live Change, Feed, Config Owner).

## Trade-offs

- **Miso's own messages on the wire, not ACP's.** One vocabulary inside and out; the Client folds the same events as the Agent. Cost: `miso acp` (spec 4) bridges the prompt lifetime and the direction of permission requests.
- **Live Changes emitted in the loop, not derived by comparing Sessions.** Nothing on the wire is derived, and the in-process build uses the same messages. Cost: about 15 write sites plus child handling change now.
- **Replies in both builds.** One outcome mechanism; the cursors are deleted everywhere. Cost: the in-process UI changes now, and `TurnInputs` loses three inputs, which changes when the interrupt hold and turn overrides lapse; PR 1 must keep their behaviour.
- **Children as their own feeds.** The Client folds child Sessions like the root, and whole child copies stop crossing the wire. Cost: the in-process build keeps the copies until qk46.8.
- **The daemon serves file search and git.** The TUI touches no files, which makes a later remote attach cheap. Cost: a round trip per `@` search and per git probe, and two more methods.
- **Exact version match with a hard restart, on first connect only.** No compatibility rules, and an old TUI left open cannot keep killing a new daemon. Cost: a running turn is cut off on upgrade and recovered as Interrupted, as ADR-0015 accepts; an old TUI must be restarted by hand. _(Superseded in P5: see Explicit upgrades.)_
- **A reconnect never starts a Daemon.** Cost: after a Daemon crash the TUI ends and is restarted by hand; the turn recovers on the next open. _(Superseded in P5: see Explicit upgrades.)_
- **`/clear` detaches only the caller on the daemon build.** A shared Session is never interrupted by someone else's `/clear`. Cost: the daemon build's `/clear` differs from the in-process build's until qk46.8.
- **Parked turns don't keep the daemon alive.** An abandoned approval cannot pin the daemon forever while the Prompt Timeout is deferred. Cost: the parked turn is recovered on the next open rather than waiting live.
- **Restorations follow the request.** Restored text lands in the terminal that cancelled. Cost: the reply carries the restored turn ids, and restorations pending in a Client's first Snapshot (crash recovery) fall back to first-acknowledge.
- **Credentials from the daemon's environment.** Simple, and matches ADR-0015's user-level settings. Cost: a later Client with different API keys uses the first Client's.
- **`flock` instance lock and SIGTERM to a pid.** Reuses spec 2's lock code. Cost: the lock is advisory, and a recycled pid is guarded only by the lock check.
- **A newline-delimited Unix socket, local only.** ACP's stdio framing; no new crates beyond tokio's `net` and `codec` features. Cost: no browser or remote Client without SSH.

### Known limitations

- `Accepted` for a config save means queued, not written (`config_saves.rs:111`).
- An `Accepted` request's lines may not reach the disk; after a restart a retry of it acts again.
- Attach re-reads the log and shares a 1024-slot delta buffer (qk46.37, deferred).
- Releases never enable `daemon`, so this ships only to people who build with the feature. _(Superseded: the daemon is on by default.)_

## Explicit upgrades (P5)

Decided after P3 (decisions.md, "P5 scope"). It replaces US-4, the US-6 retry rules and the version check; P1–P4 ship as described above and P5 removes the machinery.

- **US-4' (must) Upgrades are explicit.** `/restart` in a TUI sends `Shutdown`; the daemon exits the crash-only way; the TUI connects as on startup (starting a daemon from its own binary), resumes its Session and attaches. Running turns recover by the existing rules: a fresh provider call, and a running tool is Interrupted, never rerun. Nothing restarts the daemon on its own.
- **US-4a (must) Versions and a minimum supported version.** Each build carries its version (`CARGO_PKG_VERSION+<commit>`, set by `build.rs`) and `MIN_SUPPORTED` (a semver version). `hello` sends `{version, min_supported}` both ways; only `CARGO_PKG_VERSION` is compared. If the daemon is older than the TUI's minimum, a TUI starting in a terminal asks once whether to restart it (no restricted mode); on yes it stops that daemon, if it is still too old, and connects as on startup. Declined, not in a terminal, and in `miso -p` and `miso acp`, the Client fails with "the daemon is too old for this miso; run miso in a terminal to restart it". If the TUI is older than the daemon's minimum, the TUI exits with "this miso is too old for the running daemon; update miso". Otherwise they talk, and a different version shows "the daemon is from another miso (<version>); /restart to update". Nothing restarts on its own. Dev builds share one version, so in development only `/restart` picks up rebuilt code.
- **US-6' (must) Reconnect once.** When the daemon goes away, the TUI connects once (starting a daemon if none is listening), resumes and attaches; on failure it exits with the error. An unanswered request is reported as failed; the user resends it. No backoff, no retry table, no supervisor. `/restart` uses the same path.
- **The protocol is a tolerant reader.** Receivers ignore unknown fields, variants and methods (logged at warn) and default missing fields (`#[serde(default)]`); an unknown request is answered `method not found` (`RpcError::MethodNotFound`), so a caller never hangs. Senders may add or remove fields, variants and methods. The one forbidden change is changing an existing message's meaning or shape: add a new name instead. A release that removes something a supported peer still needs raises `MIN_SUPPORTED`. serde cannot skip an unknown variant that carries data, and the strict tool-input types (question answers, todos, shell rules, agent definitions) refuse unknown fields, so a new variant inside Session data or a change to those types also raises `MIN_SUPPORTED`.
- API: `shutdown` request, `{}` → `{}` then exit. `hello` sends and replies `{version, min_supported}`; a too-old peer is handled by the Client as in US-4a, and `VersionMismatch` is deleted.
- Removed: `detach`, `HelloResult.pid` and the unused `attach` `since` and `files` `query` params (an old peer sending them is ignored or gets `method not found`); the dirty marker, build time and `git_files` in `build.rs`; the mismatch, stop and kill path and pid signalling in the Client; `ConnectError::Upgraded`, `StillMismatched` and `Inbound::Upgraded`; the backoff, supervisor and pending-request retry.

## Open Questions

None blocking. Carried to later specs: the Prompt Timeout, continuing a cut-off turn after a crash, remote attach over SSH, and deleting the in-process path (qk46.8).
