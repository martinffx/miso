# Miso

Miso is a terminal coding-agent interface. This context defines the product-wide language for how Miso, the agent runtime, sessions, provider selection, and prompt projection relate to each other. Miso has one language, split across this file and the module `CONTEXT.md` files listed in `AGENTS.md`; each term is defined once, in the file that owns it.

## Product Language

**Miso**:
The product the user launches to work with a coding agent in the terminal.
_Avoid_: App, client, shell when referring to the product.

**UI**:
The terminal interface that accepts user input and renders a Session Projection of the active Session.
_Avoid_: Agent, session owner, transcript owner.

**Agent**:
The assistant runtime that owns the active Session and advances it in response to user input and provider output, producing user-visible output and tool activity.
_Avoid_: Bot, model, LLM when referring to the whole workflow; UI, product.

**Daemon**:
The single long-running Miso process that hosts the Agent and every Live Session, shared by all Clients. Every stop of the Daemon is treated as a crash. A `miso -p` run with no Daemon hosts its own Live Session, which no other Client can reach.
_Avoid_: Server process, backend, service.

**Deliberate Stop**:
The stop of the Daemon the user asked for, as against a stop that replaces the Daemon, a signal, or a crash. Every Client is told the Daemon is going, and so it becomes a Stopped Daemon rather than reconnecting. It is still a crash stop: work in flight is cut off, not drained, and continues on the next open. A stop the user did not ask for says nothing, because a Client left open would otherwise start the Daemon again and carry on the work just stopped.
_Avoid_: Graceful shutdown, drain, restart, quit.

**Build Id**:
The identifier of one build of Miso (its version and commit), which a Client and the Daemon exchange with their minimum supported versions. A Client and a Daemon serve each other unless one is older than the other's minimum supported version.
_Avoid_: Version, release.

**Build**:
How a running Miso was made: a release build, published by Miso's release for one platform, or a source build, made by anyone else.
_Avoid_: Build Id (which names one build's version and commit).

**Self-Update**:
Miso replacing its own binary with a newer release and moving onto it. The user chooses whether that happens without asking, after asking, or not at all.
_Avoid_: Update on its own in code (that is a Session Update).

**Runtime Directory**:
The private per-user directory where the Daemon keeps its socket and Instance Lock.
_Avoid_: State directory, temp directory.

**Instance Lock**:
The exclusive hold that makes one Daemon the only one for a Runtime Directory. It is held for as long as that Daemon runs and is free once it has stopped.
_Avoid_: Pid file, daemon lock.

**Host**:
The process-wide state shared by every root Session a process runs: config, auth, Providers and Modes.
_Avoid_: Global state.

**Session Registry**:
The Daemon's table of live root Sessions, which share one Host. It joins a Client to a root by id or starts one; a root it holds stops itself once no Client is attached to it and nothing in it is executing (a call parked on an approval or a question is not executing).
_Avoid_: Session manager, session pool.

**Live Marker**:
The Daemon's note that a root Session is live. It goes when the root closes, so one left by a stopped Daemon tells the next which Sessions may have cut-off work.
_Avoid_: Lock, pid file, heartbeat, checkpoint.

**Attached**:
A Client's hold on one live root Session, taken by opening it and given up by dropping it or by moving to a new Session (`/clear`), which leaves any other Client on the old one. Attaching and detaching only start and stop the Session updates a Client follows; the hold stays.
_Avoid_: Connection, subscription.

**Client**:
An interface that drives Sessions through the Protocol, such as the terminal UI or `miso acp`, which serves an editor over ACP. An editor thread is a Client's hold on a root Session, so editor threads and terminal Sessions are the same Sessions. A Client shows a replica of what it reads and never writes a Session.
_Avoid_: Miso (the product); UI when the interface is not the terminal one.

**Server**:
The part of the Daemon that speaks the Protocol to one Client over one stream.
_Avoid_: Connection, connection handler, Server process (the Daemon).

**Session Update**:
One message of a followed Session on the Protocol: written lines, a Live Delta, a Live Change, or word that the Session closed or that the Client fell behind and must attach again for a Snapshot.
_Avoid_: event, notification.

**Protocol**:
The contract between Clients and the Daemon: requests with replies, and Session updates that every Client following a Session receives.
_Avoid_: ACP (the external protocol `miso acp` speaks to an editor); Command when referring to the wire.

**Session**:
A conversation context, owned and written only by the Agent and read by the UI, that the user can later continue or resume. Only its durable part goes into its Session Log.
_Avoid_: Transcript, chat log when the resumable scope matters.

**Session Runtime**:
Who drives a Session's turns. Miso runs a Native Session and an external agent runs an ACP Session. A Session keeps its runtime across restarts.
_Avoid_: Mode, Provider Call.

**Agent loop**:
The task that owns one Live Session: it receives Commands, drives Provider Calls and tools, and publishes that Session. The root and each Subagent have their own.
_Avoid_: Loop task, run loop.

**Live Session**:
The single writable instance of a Session during a run, held by the Agent loop that owns it. Only one Miso process may hold a Session's Live Session; a second one that opens it fails, naming the Session. Its changes reach Clients through its Feed, and every durable change is appended to its Session Log.
_Avoid_: Session runtime, session service.

**Session Cache**:
The turns of a Session held in memory while they are in use, and read again from their source when needed. A Live Session of an idle Agent loop is no exception; a Client that is only attached does not use them.
_Avoid_: History cache, turn cache.

**Client Environment**:
The environment variables of a Live Session, taken from a Client, or from the user's login shell for a root the Daemon woke with no Client. A root keeps them until it closes, and they are never stored.
_Avoid_: Process env, ambient environment.

**Project**:
The session-storage scope for one workspace, resolved from the repository identity shared by linked worktrees, or from the current working directory when no repository exists.
_Avoid_: Worktree, clone when the storage scope matters.

**Project Key**:
The storage-safe identifier derived from a `Project` and used in session-store paths.
_Avoid_: Project, branch name.

**Workspace Root**:
The canonical root a Session is scoped to for file tools, the file picker and Shell Call execution: the Git worktree top-level of the directory the Session was created from, or that directory outside Git. It is fixed when the Session is created, and attaching or resuming from elsewhere keeps it.
_Avoid_: Project when referring to command execution.

**Launch Directory**:
The canonical directory a Session was started from. It is recorded with the Session and may be inside or equal to the Workspace Root. Instruction Files and Skills are discovered from it.
_Avoid_: cwd, Workspace Root when the exact starting directory matters.

**Session Origin**:
The pair of Workspace Root and Launch Directory recorded when a Session is created. Attaching or resuming from elsewhere keeps it, except that a Launch Directory that no longer exists is replaced by the current directory if that has the same Workspace Root (a nested worktree does not qualify), otherwise by the Workspace Root.
_Avoid_: Project, working directory.

**Project Context**:
The per-Session state resolved from a Session Origin and a Client Environment: the Project, shell, Instruction Files, Skill Catalog and Agent Catalog that apply to that Session.
_Avoid_: Project when the Session's own discovered instructions, skills and agents are meant, global config.

**Tool Registry**:
The ordered collection coupling each Tool Definition, input-schema validator, and Tool implementation. It supplies eligible Provider definitions and execution lookup.
_Avoid_: Provider-owned catalog, tool-name dispatcher.

**Execution Gate**:
The permission a Tool awaits after local validation and resolution. It opens only after required approval, scheduler admission, and the Agent's start acknowledgment.
_Avoid_: Preparation method, execution slot while waiting for approval.

**Shell Tool**:
The model-facing tool that requests a one-shot Shell Call from the Workspace Root using the canonical command and resolved interpreter shown to the user. A call needs approval, in every Sandbox Mode, unless every segment of its command matches a Permission Rule, or Yolo Mode is on, in which case the call runs or is refused, and prompts only when its program is a path outside the workspace that no Permission Rule matches. With Auto Approval on, a call needing approval goes to the Decision Model first. An allowed call runs in the Sandbox unless it is an Unsandboxed Request, which Default Permissions never clear (see `crates/agent/CONTEXT.md`). A User Shell Call runs the same way without the approval gate and outside the Sandbox.
_Avoid_: Bash mode, interactive shell.

**Auto Approval**:
The per-root-Session toggle that sends calls awaiting approval to the Decision Model for Review instead of presenting them at the Prompt from the start; every Subagent of that Delegating Session follows the toggle live. It is not a security boundary.
_Avoid_: Auto mode, Mode, permission policy, sandbox.

**Decision Model**:
The native Model selected to issue a Ruling (approve, deny, or escalate to the user) on a call awaiting approval while Auto Approval is on.
_Avoid_: Decider (a side-effect-free Session function), reviewer agent.

**Yolo Mode**:
The user-controlled root-Session setting under which shell calls skip prompts: readable, in-workspace calls run and all others are refused, except a program run by a path outside the workspace, which follows the Permission Rules. MCP calls are permitted without a prompt and never refused.
_Avoid_: bypass, dangerous mode, Mode (the prompt selection).

**Turn**:
The canonical ordered unit inside a Session.
_Avoid_: Entry, message when referring to the product-level session model.

**Provider**:
The LLM service integration selected by the user, used by Miso for model interaction.
_Avoid_: Model when referring to the whole external service boundary.

**Model**:
The model identifier selected for a Provider call, such as `openai/gpt-5.5`.
_Avoid_: Provider, agent.

**Mode**:
The runtime selection that chooses main's Mode Prompt, such as `code`, `plan`, or `review`. Subagents inherit the Mode's restrictions. Work a restart cut off continues in the Mode it ran in.
_Avoid_: Session mode, Provider Profile, Model.

**Mode Prompt**:
The System Context text body associated with a Mode, loaded from a built-in definition or configured prompt file.
_Avoid_: User Turn, Session history, Provider request, the bare word Prompt (it means what is waiting on the user).

**Skill**:
A named instruction package discovered from a `SKILL.md` file and its containing directory. Loaded instructions become ordinary Session history and do not change the active Mode or tool permissions.
_Avoid_: Instruction File, Mode, plugin.

**Skill Catalog**:
The immutable startup collection of effective skill metadata, canonical directories, blocked names, and discovery diagnostics, shared by the UI and Agent.
_Avoid_: Active skills, body cache.

**Config**:
The user-controlled startup configuration that selects product behavior such as Provider, Model, Mode, Theme, and log level.
_Avoid_: Session state, auth state.

**Saved Default**:
A setting's value in `miso.toml`, used when a new session starts. The theme, model and mode pickers save their pick to it. It differs from the session's current value after a pick that could not be saved (an env-locked key or no loaded config), after Shift-Tab mode cycling or `/plan`, after a clean-context build, or on a resumed session.
_Avoid_: Current setting, preference.

**Env Lock**:
An environment variable that overrides a Saved Default, which makes that setting read-only in the Config Prompt (see `crates/ui/CONTEXT.md`).
_Avoid_: Disabled setting.

**Theme**:
The configured visual style used by the UI.
_Avoid_: Palette when referring to the user-facing setting.

## Session Language

**System Context**:
Stable instructions for the model, separate from Session history. Main uses the active Mode Prompt. A Subagent uses shared guidance, then its optional role instructions, then the planning-only restriction in Plan Mode. Both append loaded Instruction Files.
_Avoid_: Session turn, transcript.

**Continue**:
Open the most recent existing Session whose Workspace Root is the current one.
_Avoid_: Resume when the user is not selecting a specific Session.

**Resume**:
Open a specific existing Session in the current `Project`.
_Avoid_: Continue when the user is selecting by identity.

**Session Store**:
The local durable storage boundary for Session Logs, scoped by `Project`.
_Avoid_: Auth store, config file.

**Session Log**:
The append-only, numbered sequence of Session Events that is a Session's stored form in the `Session Store`, one per Session, child Sessions included.
_Avoid_: Session Record (retired: the whole-file form it replaced), save file, transcript.

**Stored Session**:
A `Session` as found in the `Session Store`, replayed from its `Session Log` (or imported from an old whole-file record), with its origin, branch and times.

**Branch**:
The source control branch captured as session metadata when a `Session` is created. It may be unknown when no branch can be resolved.
_Avoid_: Current branch when referring to stored session metadata.

**Compaction**:
Create a new Session from a summary of an older Session.
_Avoid_: In-place rewrite, truncation.

**Parent Session**:
The source Session summarized to create a compacted child Session.
_Avoid_: Previous session when the durable source relationship matters.

**Session Summary**:
The summary carried forward from a Parent Session into a compacted child Session.
_Avoid_: System context, transcript.

**Piped Text**:
Literal text sent with a prompt, never read for commands, Skills or File References.
_Avoid_: Stdin, attachment, pasted input.

## Diagrams

### Architecture

```mermaid
flowchart TD
    Config[Config]
    Auth[Auth]
    Theme[Theme]
    Provider[Provider]
    UI[UI]
    Daemon[Daemon]
    Agent[Agent]
    Session[Session]
    SessionStore[Session Store]

    Config --> Theme
    Config --> Provider
    Auth --> Provider
    Theme --> UI
    UI -->|Protocol| Daemon
    Daemon --> Agent
    Provider --> Agent
    Agent --> Session
    Session --> SessionStore
    Session -->|Session Updates| UI
    Agent --> Provider
```

### Startup Sequence

```mermaid
sequenceDiagram
    participant User
    participant CLI
    participant UI
    participant Daemon
    participant Agent

    User->>CLI: launch Miso
    CLI->>CLI: load config
    CLI->>Daemon: connect, starting the Daemon if none runs
    Note over Daemon: loads config and Auth, builds the Provider
    CLI->>Daemon: open a Session (new, continue or resume)
    Daemon->>Agent: start or attach the Session's Agent
    Daemon-->>UI: Snapshot, then Session Updates
    CLI->>UI: start UI with theme
```

## Example Dialogue

Developer: "If the user resumes work tomorrow, do we reopen the same app state?"

Domain expert: "No. The app state is gone with the run. The resumable thing is the `Session`: the `Agent` writes it through its `Live Session`, the `UI` follows it through a `Window`, and its durable part is what the `Session Store` keeps, as the Session's `Session Log`."

Developer: "When a new user message arrives, do we rebuild the whole prompt?"

Domain expert: "We append a new `Turn` to the `Session`, then produce a new `Prompt Projection`. The `Cache Prefix` should stay stable while new Turns append at the end."

Developer: "If I open a linked worktree, do I get a different session namespace?"

Domain expert: "No. The storage scope is the `Project`, not the worktree path. Linked worktrees share one `Project`, and the `Project Key` is what appears in the `Session Store` path."

Developer: "When I resume an old Session, do future model calls reuse whatever provider settings were stored at the time?"

Domain expert: "No. The durable `Session` holds conversation history, not runtime model settings. Resume loads the stored `Session`, then future provider calls use the current `Config`, except that work a restart cut off continues in its own `Mode`."

Developer: "What happens when a Session gets too large?"

Domain expert: "We use `Compaction`: create a new Session with a `Summary Turn`, and link it back to the original `Parent Session`."
