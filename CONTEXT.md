# Miso

Miso is a terminal coding-agent interface. This context defines the product-wide language for how Miso, the agent runtime, sessions, provider selection, and prompt projection relate to each other.

## Product Language

**Miso**:
The product the user launches to work with a coding agent in the terminal.
_Avoid_: App, client, shell when referring to the product.

**MisoApp**:
The application runtime that coordinates the UI and the Agent for one active run of Miso.
_Avoid_: Product, shell when the distinction from Miso matters.

**UI**:
The terminal interface that accepts user input and renders a projection of the active Session.
_Avoid_: Agent, transcript owner.

**Agent**:
The assistant runtime that receives instructions, works on a Session, and produces user-visible output and tool activity.
_Avoid_: Bot, model, LLM when referring to the whole workflow.

**Agent Definition**:
A startup-loaded name, description, prompt, optional identity color, and settings overrides used to launch a child. YAML frontmatter can supply the name; otherwise the filename supplies it. Built-in `general` inherits the delegating agent's settings.
_Avoid_: Session, live configuration.

**Subagent Run**:
One child Session executing one assignment, with a durable outcome and inspectable history. It cannot delegate or resume execution after recovery.
_Avoid_: Parent Session, background shell task.

**Delegating Session**:
The root Session that launched a Subagent Run. This relationship is distinct from compaction's Parent Session.
_Avoid_: Parent Session when referring to delegation ownership.

**Viewed Agent**:
The root or child whose Session Projection is displayed. Inspection does not change the active runtime Session or affect execution.
_Avoid_: Active Session, resumed child.

**Session**:
A durable conversation context that the Agent works on and the user can later continue or resume.
_Avoid_: Transcript, chat log when the resumable scope matters.

**Checklist**:
The ordered, Agent-maintained list of Todos belonging to one Session. It records
current progress and survives continue and resume.
_Avoid_: Project task tracker, shared task list.

**Project**:
The session-storage scope for one workspace, resolved from the repository identity shared by linked worktrees, or from the current working directory when no repository exists.
_Avoid_: Worktree, clone when the storage scope matters.

**Project Key**:
The storage-safe identifier derived from a `Project` and used in session-store paths.
_Avoid_: Project, branch name.

**Workspace Root**:
The canonical root for file tools, the file picker, and Shell Call execution: the Git worktree top-level, or canonical launch directory outside Git.
_Avoid_: Project when referring to command execution.

**Tool Registry**:
The ordered collection coupling each Tool Definition, input-schema validator, and Tool implementation. It supplies eligible Provider definitions and execution lookup.
_Avoid_: Provider-owned catalog, tool-name dispatcher.

**Execution Gate**:
The permission a Tool awaits after local validation and resolution. It opens only after required approval, scheduler admission, and the Agent's durable checkpoint.
_Avoid_: Preparation method, execution slot while waiting for approval.

**Shell Tool**:
The model-facing tool that requests a one-shot Shell Call from the Workspace Root using the canonical command and resolved interpreter shown to the user. A call needs user approval unless every segment of its command matches a Permission Rule.
_Avoid_: Bash mode, interactive shell.

**Approval Batch**:
The immutable Agent-owned review record for approval-required calls from one Provider response. It retains tool-supplied review facts and decisions; Shell Calls include the canonical command, timeout, Workspace Root, and resolved interpreter.
_Avoid_: UI execution state, permission policy.

**Permission Rule**:
A shell glob (literal words with an optional trailing `*`) that lets a Shell Call skip approval when it matches every pipeline/`;`/`&&`/`||` segment of the command. Rules come from three sources combined by union with no precedence: Default Permissions, user-authored Config, and Session Rules. Permission Rules only reduce prompts; they are not a security boundary.
_Avoid_: Allowlist, permission policy, deny rule.

**Default Permissions**:
The built-in, fixed Permission Rules for routine read-only commands such as `ls`, `cat`, and `git status`.
_Avoid_: Whitelist, safe commands.

**Session Rules**:
Permission Rules added by explicit "don't ask again" choices or `/permissions`, owned by the root Session and read live by its Subagent Runs. The user can remove them; Config and Default Permissions are read-only.
_Avoid_: Remembered approvals, per-agent rules.

**Turn**:
The canonical ordered unit inside a Session.
_Avoid_: Entry, message when referring to the product-level session model.

**Provider**:
The selected LLM service integration that Miso uses for model interaction.
_Avoid_: Model when referring to the whole external service boundary.

**Model**:
The model identifier selected for a Provider call, such as `openai/gpt-5.5`.
_Avoid_: Provider, agent.

**Mode**:
The runtime selection that chooses which Prompt Miso uses as System Context for future provider calls, such as `code`, `plan`, or `review`.
_Avoid_: Session mode, Provider Profile, Model.

**Prompt**:
The System Context text body associated with a Mode, loaded from a built-in definition or configured prompt file.
_Avoid_: User Turn, Session history, Provider request.

**Instruction File**:
A supported `AGENTS.md` file, discovered once at startup from global or Project locations. Instruction File contents are appended to the active Mode Prompt to form provider-facing System Context.
_Avoid_: Prompt, Session Turn, durable history.

**Skill**:
A named instruction package discovered from a `SKILL.md` file and its containing directory. Loaded instructions become ordinary Session history and do not change the active Mode or tool permissions.
_Avoid_: Instruction File, Mode, plugin.

**Skill Catalog**:
The immutable startup collection of effective skill metadata, canonical directories, blocked names, and discovery diagnostics, shared by the UI and Agent.
_Avoid_: Active skills, body cache.

**Skill Invocation**:
A request to load a Skill through the `skill` tool, owned by the User Turn or Assistant Turn that requested it.
_Avoid_: Mode switch, prompt replacement.

**Config**:
The user-controlled startup configuration that selects product behavior such as Provider, Model, Mode, Theme, and log level.
_Avoid_: Session state, auth state.

**Theme**:
The configured visual style used by the UI.
_Avoid_: Palette when referring to the user-facing setting.

**Auth Command**:
A CLI flow that acquires or stores credentials for a Provider.
_Avoid_: Login when the distinction from generic account access matters.

## Session Language

**System Context**:
Stable model-facing instructions and contextual guidance, composed from the active Mode Prompt plus loaded Instruction Files, that are separate from Session history.
_Avoid_: Session turn, transcript.

**Prompt Projection**:
The provider-specific input assembled from System Context, Session Turns, and provider-native continuity items such as Responses Reasoning Items.
_Avoid_: Transcript, request body when the domain boundary matters.

**Reasoning Item**:
Provider-native reasoning continuity data plus visible summary text stored as a durable assistant Item. The UI may label the summary as Thinking.
_Avoid_: Raw chain-of-thought, assistant response text.

**Continue**:
Open the most recent existing Session in the current `Project`.
_Avoid_: Resume when the user is not selecting a specific Session.

**Resume**:
Open a specific existing Session in the current `Project`.
_Avoid_: Continue when the user is selecting by identity.

**Session Store**:
The local durable storage boundary for `Session` records, scoped by `Project`.
_Avoid_: Auth store, config file.

**Session Record**:
The serialized durable representation of one `Session` stored in the `Session Store`.
_Avoid_: Session when the stored form matters.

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

**Summary Turn**:
The initial Turn in a compacted child Session that carries the Session Summary.
_Avoid_: Assistant turn, system turn.

## Diagrams

### Architecture

```mermaid
flowchart TD
    Config[Config]
    Auth[Auth]
    Theme[Theme]
    Provider[Provider]
    MisoApp[MisoApp]
    UI[UI]
    Agent[Agent]
    Session[Session]
    SessionStore[Session Store]

    Config --> Theme
    Config --> Provider
    Auth --> Provider
    Theme --> MisoApp
    Provider --> MisoApp
    MisoApp --> UI
    MisoApp --> Agent
    Agent --> Session
    Session --> SessionStore
    Session --> UI
    Agent --> Provider
```

### Startup Sequence

```mermaid
sequenceDiagram
    participant User
    participant CLI
    participant Config
    participant Auth
    participant Provider
    participant MisoApp
    participant UI
    participant Agent

    User->>CLI: launch Miso
    CLI->>Config: load config
    CLI->>Auth: resolve credential source
    Auth-->>CLI: credential
    CLI->>Provider: build provider from config + auth
    Provider-->>CLI: active provider
    CLI->>MisoApp: create with theme, provider, call settings
    MisoApp->>UI: start UI
    MisoApp->>Agent: start Agent
```

## Example Dialogue

Developer: "If the user resumes work tomorrow, do we reopen the same app state?"

Domain expert: "No. `MisoApp` is the runtime coordinator for one run. The durable thing is the `Session`, which the `Agent` continues and the `UI` renders."

Developer: "When a new user message arrives, do we rebuild the whole prompt?"

Domain expert: "We append a new `Turn` to the `Session`, then produce a new `Prompt Projection`. The `Cache Prefix` should stay stable while new Turns append at the end."

Developer: "If I open a linked worktree, do I get a different session namespace?"

Domain expert: "No. The storage scope is the `Project`, not the worktree path. Linked worktrees share one `Project`, and the `Project Key` is what appears in the `Session Store` path."

Developer: "When I resume an old Session, do future model calls reuse whatever provider settings were stored at the time?"

Domain expert: "No. The durable `Session` holds conversation history, not runtime model settings. Resume loads the stored `Session`, then future provider calls use the current `Config`."

Developer: "What happens when a Session gets too large?"

Domain expert: "We use `Compaction`: create a new Session with a `Summary Turn`, and link it back to the original `Parent Session`."
