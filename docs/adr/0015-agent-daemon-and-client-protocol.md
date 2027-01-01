# ADR-0015: One Agent Daemon, Many Clients, an ACP-Shaped Protocol

## Status

Accepted. Implemented, `miso acp` included (see the 2026-12 amendment below). It amends [ADR-0007](0007-minimal-terminal-only-scope.md) (Miso ships a terminal client, and other clients become possible). It also supersedes the parts of [ADR-0008](0008-event-driven-layered-architecture.md), [ADR-0011](0011-session-as-persistent-shared-state.md) and [ADR-0012](0012-change-detection-by-structural-sharing.md) in which the UI reads the published Session through a Session View, and the Session-observation parts of [ADR-0013](0013-lazy-typed-views-over-the-published-session.md) and [ADR-0014](0014-react-style-components-stores-and-a-frame-tick.md). (Amended 2026-12: the `daemon` Cargo feature is removed and the daemon is the only build; the in-process app is deleted. The Session View was still in the tree then; it was removed on 2026-12-11, see `docs/specs/2026-12-10-session-view-removal/`.)

## Context

The UI reads the Agent's in-memory Session through a `watch` channel. Four rounds of work (#38, #41, the revision counter, and eight `ptr_eq`, epoch and id tricks for spotting one-shot outcomes) went into making that shared memory safe and cheap to read. The arrangement ties every interface to one process and one Workspace Root. Turns die with the terminal, two Miso processes can overwrite the same Session (ADR-0011), and nothing else, such as an editor, can drive the Agent.

Other agents keep their own protocol inside and add ACP at the edge. OpenCode uses an HTTP and SSE server with an `opencode acp` adapter. Codex uses its own app-server protocol, in-process, over stdio or over WebSocket. The goose CLI still embeds its core. ACP v2 is a flag-gated draft (14 alphas since July 2026), and the Rust SDK has had four major versions since June 2026. Its design is still the right model: upserts by id, a turn state that marks the end, resume with replay or a snapshot, config options, and elicitation.

## Decision

**Crash-only.** Things crash, non-deterministically, all the time. Every stop is treated as a crash, there is one recovery path, and upgrades get no special handling.

- **One Agent daemon serves every client.** The TUI, `miso acp` and any later interface are clients, and no memory is shared. The daemon exists so that turns outlive clients, several clients can attach to one Session, and one process can serve many Projects.
- **Clients start the daemon** when it is not running. A single instance lock keeps it to one. It exits after an idle grace period with no clients attached and no turn running.
- **The Session owns its Workspace Root.**
  - A new Session takes the git root of the client's directory. Attaching or resuming from anywhere keeps the Session's own root.
  - The client's environment is captured when the Session is made live and kept in memory only, never in the Session Record. (Amended 2026-12-31: a Session the daemon wakes with no client takes a login shell's environment instead, see below.)
  - Agent definitions are read from the Session's Workspace Root; Instruction Files and Skills from its Launch Directory, at the same moment and fixed for the Live Session. Project-level Mode Prompts and Permission Rules would also be per Session if added.
  - User-level settings apply to the whole daemon. Theme belongs to the client.
- **Miso's own protocol, shaped like ACP v2:**
  - Requests get typed replies.
  - Each Session publishes upserts keyed by id, with a sequence number. A client gets a snapshot when it attaches, and attaches again if it detects a gap.
  - The protocol carries no terminal concepts.
- **Clients don't stomp on each other.**
  - One writer per Session applies requests in arrival order.
  - Each request names its target, such as a turn or an item, and is rejected if that target has changed.
  - Approvals and questions are Session state that every client sees, and the first decision wins.
  - A change of Model or Mode applies from the next provider call.
- **Pending decisions time out.** The timeout clock always runs. When it expires, the turn stops and the call settles as Timed Out, never as a user's Deny. (Amended 2026-12-16: dropped. A Prompt waits as long as a Client is attached. With none attached it keeps neither the Session nor the daemon alive, and the turn is recovered on the next open. A Client that cannot answer may bring its own timeout.)
- **Retries are safe.** Every request that changes a Session carries a client-generated request id, stored with its effect, so a retry gets the original reply and never acts twice. Clients reconnect, attach again and retry with the same id. (superseded: see the 2026-12 amendment)
- **Restarts are hard.** A new version kills the old daemon and starts the new one. (superseded: see the 2026-12 amendment)
  - Recovery follows the existing rules: unstarted calls become Cancelled, running ones Interrupted. Recovery never executes a tool. (Amended 2026-12-31: a cut-off turn that continues runs `read` and `skill` calls again and puts calls that had not started through the Execution Gate; see the amendment below.)
  - The new daemon then continues the cut-off turn with a fresh provider call. The cut-off call's result tells the model it may or may not have run, so the model can check with read-only tools before repeating a write or command.
  - Permission Rules and the workspace boundary (ADR-0005) still apply.
  - (Amended 2026-12-31: a root's cut-off turn now continues when its loop starts, which is when a client opens the Session or a new daemon wakes it (see the next item). A message the model had not answered is sent again. A `read` or `skill` call that was running is run again; any other running call becomes Interrupted and the model is told it may have partially run; calls of an unfinished response that had not started become Cancelled; every other unfinished call passes the Execution Gate again; questions and plan reviews stay open. Work the user stopped does not continue, nor does work whose Mode the log does not hold, as in v0.1.0, and work cut off five times in a row without progress ends Interrupted. A Subagent whose Assignment is open continues by the same rules when its root is opened, in the Mode its own log holds (the one its Assignment started in). A stopped Subagent logs the stop in its own Session. A root that closes does not stop its Subagents: a running one settles Cancelled with no stop logged, while one whose turn waits for the user, or that has not started again yet, keeps its Assignment open. See [Restart Continuation](../specs/2026-12-30-restart-continuation/design.md).)
  - (Amended 2026-12-31: a new daemon takes up cut-off work itself when it starts, with no client. Each live root leaves a marker on disk, removed when the root closes. The daemon opens the marked Sessions that have work to continue, at most 4 at once, and does not start its idle grace period until it has. A marker was chosen over a scan of every log, which is slow and would wake old Sessions, and over a list written at shutdown, which misses crashes; see the design's Trade-offs. A woken Session takes the environment of the user's login shell, run in its Launch Directory. If that fails or takes more than 5 seconds, the Session waits for a client, which brings its own. The environment is never written to disk. A `miso -p` run that hosts the Server writes no marker and wakes nothing.)
- **`miso acp` is a thin stdio proxy** from ACP to the shared daemon. Zed's Sessions are the TUI's Sessions. It targets ACP v1 now and v2 once that stabilises, and Miso-only features travel as `_miso` extensions. (Amended 2026-12: `miso acp` is built, on ACP v1 only. It is not a byte proxy: each editor thread is an ordinary Client with its own Daemon connection, and what the editor sees is the difference between the Client's Replica and what it was already sent. No `_miso` extensions are used; Miso-only settings, Yolo Mode and Auto Approval included, are standard config options. See `docs/specs/2026-12-16-miso-acp/`.)

- **Rollout: side by side behind a build flag (historical; the flag is removed, see the Status amendment).** The daemon is compiled only with the Cargo feature `daemon`, which is off by default. Without it, Miso runs in-process exactly as today and ships no daemon code. Work lands on `main` in small steps behind the feature; CI lints both builds and tests the daemon build. The feature is removed once the daemon is the default; only then is the shared-memory seam deleted.

The transport (JSON-RPC 2.0 on a Unix socket, as NDJSON or WebSocket), the timeout default and the Session Store backend (SQLite is the leading candidate) are left to the spec.

(Amended 2026-12: upgrades are explicit. The protocol is a tolerant reader: unknown fields, variants and methods are ignored (an unknown request is answered `method not found`), missing fields take defaults, and an existing message never changes meaning. Each release has a minimum supported version; `hello` exchanges both, a TUI facing a too-old daemon offers only `/restart`, a too-old TUI exits, and otherwise it shows a notice and the user runs `/restart`, which stops the daemon and starts one from the TUI's binary. A dropped connection is reconnected once, without retrying requests. See the agent-daemon spec, "Explicit upgrades (P5)".)

(Amended 2027-01-01: a TUI facing a too-old daemon does not open restricted to offer `/restart`. Before the TUI starts, it asks a yes/no question in the terminal, and restarts the daemon on yes. A daemon that is no longer too old when the user answers is left running. Other Clients, and a TUI with no terminal to ask in, fail with the reason.)

(Amended 2027-01-01: when a TUI's reconnect reaches a daemon of another build, commit included, or one that refuses it as too old, it execs the binary at its recorded path instead of carrying on, handing its drafts over in a private file, at most once per daemon build. A too-old TUI that cannot relaunch, as when no newer binary is there, shows the refusal, and quits if nothing is unsent. After a reconnect it does not relaunch from, it asks again for the Mode, and for the Model of a Session with no turns, that the reload lost. `/restart` has no rule of its own. See `docs/specs/2027-01-01-autoupdate/design.md`.)

(Amended 2027-01-01: `miso -p` does not stop at one attempt: when its connection to a daemon drops, it tries to connect again for up to 60 seconds, starting a daemon if none is listening, opens and attaches to the same Session, and sends waiting decisions and a Cancel in flight again, but never the prompt. `miso acp` waits the same way, holding what the editor sends meanwhile. It then asks for the Mode the thread showed, and reopens a Session with no turns, which has no log, as an empty one under its id, on the Model it had.)

(Amended 2026-12-29: `miso -p` may host the Server in its own process, and only `miso -p` may. It does so when no daemon is running, because a script must leave no process behind. It is still a Client that speaks the protocol, over one end of a stream pair, so no memory is shared. It takes no instance lock and opens no socket, so nothing else can attach and a daemon can start beside it. When a daemon is running, `-p` is an ordinary Client of it, which keeps that daemon the only process that refreshes a ChatGPT login. An in-process run ends in order, not as a crash: the Session's work is stopped and saved, for up to five seconds, and then every process it started is ended. If that wait runs out, `-p` says that the Session may not be fully saved, and crash recovery applies on the next open. See `docs/specs/2026-12-27-miso-print/`.) (Amended 2026-12-31: an in-process run refuses a Session with work to continue without opening it, because opening it would restart that work and the run's end would then stop it for good.)

## Considered Options

- **Keep shared memory (`watch` plus Session View):** rejected. It keeps the UI and the Agent in one process, keeps the identity tricks, and leaves no way for another client to attach. (Amended 2026-12-11: SessionView and the published watch were removed; Clients and tests read the Session through the Feed (a Replica) — see `docs/specs/2026-12-10-session-view-removal/`.)
- **Make ACP the internal protocol:** rejected for now. v2 is a draft, the SDK churns, and Miso's richest features would all be extensions. The protocol is shaped so that switching later is cheap.
- **gRPC:** not favoured. It adds a second type system to map, and browsers need a proxy.
- **Drain or rolling handover on upgrade:** rejected as unnecessary. A second recovery path would be exercised rarely, and crash recovery has to exist anyway.
- **Asking the user before resuming after a restart:** rejected. Headless clients and editors cannot answer.

## Consequences

- A rule-allowed Shell Call cut off by a restart may run again if the model decides to repeat it. Calls that match no Permission Rule need approval again.
- (Amended 2026-12-31: woken work can spend tokens with nobody watching. A login shell's environment lacks what the user set by hand in a terminal, and the woken Session keeps it until it closes, even if a client attaches. After a crash with no client, nothing runs until something starts the daemon.)
- The Session Record gains the Workspace Root and Launch Directory, which means a format bump (v5). v4 records are still read and rewritten as v5.
- Process-wide startup state (the Workspace Root, the Skill Catalog, Instruction Files) becomes per Session.
- The UI keeps a replica of the Session built from protocol messages. (Amended 2026-12: it keeps importing the shared Session model — `Session`, `SessionEvent`, `LiveDelta`, `LiveChange` and `fold`/`validate_folded`/`stream`/`apply_live`. Only `UiPicker` and `ProviderEntry` leave the protocol; `Builtin` stays, reshaped to agent-side variants plus `ClientOnly`. See `docs/specs/2026-12-01-agent-daemon`.)
- `UiPicker` (including its Themes picker variant) and `ProviderEntry` leave the protocol; `Setting::Theme` stays in `Action::SetSetting` and `ConfigState`.
- The Agent's `LoopHarness` and the UI's `TestPublisher` are replaced by tests that drive the protocol.
