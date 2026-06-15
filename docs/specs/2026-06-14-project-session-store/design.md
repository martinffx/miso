# Project Session Store

Status: approved for implementation

## Problem

Miso's domain language already treats a `Session` as a durable conversation context owned by the `Agent`, and it explicitly names a `Session Store` as the persistence boundary. The current implementation still keeps the active `Session` only in memory for one `MisoApp` run. When Miso exits, the conversation is lost.

The first persistence slice should store sessions locally, scoped per project rather than globally. The user clarified that a project is defined by its git root, and worktree sessions should belong to the same project rather than being isolated by the worktree path.

The resulting design should stay file-backed, keep the `Agent` as owner of the canonical `Session`, and define how new sessions, continue, resume, and persistence timing behave without yet implementing the code.

## Scope

**In scope:**
- Define a local `Session Store` for durable session records.
- Scope stored sessions per project, where project identity is derived from the repository identity shared by linked worktrees.
- Treat multiple worktrees of the same repository as one project scope.
- Store each durable `Session Record` at `~/.config/miso/sessions/{project}/{session_id}.json` when `XDG_CONFIG_HOME` is unset, or the equivalent config-home location when it is set.
- Support the agent-owned `Session` domain as the durable source of truth.
- Add project-scoped continue and resume startup behavior.
- Move provider/model call settings out of durable session state.
- Add durable session and turn timestamps.
- Identify the startup, runtime, and UI seams that session loading and saving must cross.

**Out of scope:**
- SQLite-backed persistence in the first slice.
- Cross-project search or global session indexing.
- Session compaction execution.
- Multi-user or remote session sync.
- Export/import formats beyond the local session record format.
- Session list/delete UX.
- Prefix matching for session ids.
- Persisting provider/model settings as session metadata.

## User Stories

**US-1: Keep a conversation after Miso exits**
- As a user, I want my session stored durably, so that I can continue it later.
- Given I have an active session, when Miso exits and later restarts, then the session can be reopened from the local `Session Store`.
- Priority: must.

**US-2: Scope sessions to the project, not the worktree**
- As a user, I want sessions grouped by project, so that separate worktrees of the same repository share the same session history.
- Given I open two worktrees of one repository, when Miso resolves project scope, then both runs map to the same project-level session storage.
- Priority: must.

**US-3: Preserve the current runtime ownership model**
- As a developer, I want the `Agent` to remain the owner of the canonical `Session`, so that persistence extends the current architecture instead of moving session ownership into the UI.
- Given a session is loaded or saved, when runtime components interact, then the `Agent` still owns and mutates the canonical `Session` and the UI still renders `Session Projection` snapshots.
- Priority: must.

**US-4: Start new sessions by default**
- As a user, I want plain `miso` to start a new session, so that opening the app does not automatically re-enter older work.
- Given stored sessions already exist for the current project, when I run `miso`, then a new session starts and no old session is auto-opened.
- Priority: must.

**US-5: Reopen project-local session history explicitly**
- As a user, I want explicit continue and resume behavior, so that I can reopen prior work without searching global history.
- Given stored sessions exist for the current project, when I run `miso -c`, then the most recently updated session for that project opens.
- Given I know a full session id for the current project, when I run `miso -r <session_id>`, then that exact session opens.
- Priority: must.

## Constraints

- A `Session` is the durable conversation context; the UI must not become the source of truth.
- A `Session Store` is a separate boundary from `AuthStore` and `Config`.
- Project scope is based on repository identity shared by linked worktrees, not on the individual worktree path.
- Outside git, project scope falls back to the canonical current working directory.
- Session records are file-backed and live under the config directory as `sessions/{project}/{session_id}.json`.
- `{project}` is a `Project Key`, not a raw filesystem path.
- `Project Key` format is `name + hash`.
- For git-backed projects, the hash input is the canonical git common-dir path.
- For cwd fallback projects, the hash input is the canonical cwd path.
- Plain `miso` starts a new session.
- `miso -c` / `miso --continue` opens the latest session in the current project.
- `miso -r <session_id>` / `miso --resume <session_id>` opens the exact full-UUID session in the current project only.
- New session files are created after the first user turn, not at startup.
- User turns persist immediately.
- Assistant turns persist when finalized, interrupted by cancel, or interrupted during clean shutdown.
- Streaming assistant deltas are not persisted on every token.
- Session records use normal file permissions, not forced private `0600` permissions.
- Session records store `branch` metadata from session creation time only, and it may be null.
- Session records store session-level `created_at` and `updated_at`.
- Turns store `started_at` and `ended_at`; user turns set both to the same timestamp.
- Provider/model settings are runtime state, not durable session state.
- The repository currently uses local filesystem-backed persistence for other startup state.
- The current runtime has no persistence seam yet; startup constructs provider/config/auth state and then creates a fresh agent session.
- The current UI expects snapshots from the agent and does not bootstrap itself from disk.
- The current `Session` type is not yet serializable.

## Research Findings

### Current startup flow creates a fresh in-memory session every run

- `src/main.rs` loads `Config`, resolves the auth path and `AuthStore`, builds the active `Provider`, derives `CallSettings`, and then calls `run_app(config, provider, initial_settings)`.
- `src/app.rs` builds `MisoApp` from `theme`, `provider`, and `initial_settings` only.
- `MisoAgent::spawn(...)` starts `agent_task(...)`, which constructs `let mut session = Session::with_settings(initial_settings);` inside the task.

Implication:
- There is currently no startup path for loading a durable `Session Record` before the agent loop begins.
- Persisted session support will need a new seam before or during agent startup so the agent loop can begin from an existing `Session` instead of always calling `Session::with_settings(...)`.
- Because provider/model settings are no longer part of durable session identity, this seam also needs to separate runtime call settings from loaded session history.

### The agent already owns the canonical durable shape

- `src/agent/types.rs` defines `Session`, `Turn`, `UserTurn`, `AssistantTurn`, `SummaryTurn`, `Item`, and turn/item lifecycle methods.
- The current in-memory `Session` already matches the documented domain language better than the older flat entry model.
- `Session.id` is a stable UUID for the lifetime of the running agent task and is already reused across provider calls.
- `tests/agent_loop.rs` verifies that the same agent session id is reused across turns.

Implication:
- The persistence format should serialize the agent-owned `Session` domain or a thin `Session Record` wrapper around it, rather than inventing a second transcript model.
- The existing `Session.id` is the natural durable session identifier unless later requirements introduce a separate storage id.
- The current `Session.settings` field is now a design mismatch, because future provider calls on resume should use current config rather than durable session metadata.

### The agent emits snapshots only after runtime changes

- `src/agent/loop_task.rs` sends `AgentEvent::SessionSnapshot(session.clone())` after enqueue, stream deltas, finalize, interrupt, and provider error handling.
- It does not emit an initial snapshot when the task starts.
- `src/ui/realm/model.rs` begins with `latest_session: None` and updates only through `apply_session_snapshot(...)`.

Implication:
- Resume behavior cannot rely on the current event flow alone.
- A resumed session will need an explicit bootstrap snapshot path, either by emitting an initial `SessionSnapshot` from the agent at startup or by another equivalent agent-owned initialization flow.

### The UI already treats the session as a projection input, not owned state

- `src/ui/realm/model.rs` stores `latest_session: Option<Session>` only as the latest snapshot received from the agent.
- `turn_from_session(...)`, `render_session_lines(...)`, and commit planning all derive from session snapshots.
- `src/ui/realm/agent_events.rs` coalesces multiple ready `SessionSnapshot` events down to the latest snapshot before update.

Implication:
- The current architecture is compatible with loading persisted sessions, as long as the agent remains the source of snapshots.
- Persistence should not be implemented by teaching the UI to read session files directly.

### Existing local persistence uses filesystem-backed records

- `src/config.rs` reads and writes config from `$XDG_CONFIG_HOME/miso/miso.toml` or `~/.config/miso/miso.toml`.
- `src/auth.rs` stores credentials in a JSON file under `dirs::data_local_dir()/miso/auth.json`.
- `AuthStore::write_to(...)` creates parent directories, writes JSON, repairs Unix permissions to `0600`, and rejects symlinked paths.
- The repository already depends on `serde`, `serde_json`, `uuid` with `serde`, and `dirs`.
- `Cargo.toml` has no SQLite dependency or migration framework.
- The user confirmed the target durable layout should be `sessions/{project}/{session_id}.json`.
- The user chose to store sessions under the same config-home base used by `miso.toml`, not under the current auth-store data directory.

Implication:
- File-backed session storage is the lowest-friction first slice and matches current repository conventions.
- Reusing the auth-store pattern for path resolution and parent directory creation is more consistent than introducing SQLite immediately, even though the permission policy differs.
- The session store layout should be directory-oriented: one project directory containing one JSON file per session.

### There is no existing project-root resolution seam

- A repository-wide search found no current Rust code for git-root resolution, worktree detection, or repository identity derivation.
- Startup currently relies on config path resolution, auth path resolution, and the current process environment, but not on repository metadata.

Implication:
- Per-project session storage requires a new project-resolution boundary.
- The spec will need to define how Miso resolves repository identity from the git common dir at startup, how it falls back to cwd outside git, and how it derives a stable `Project Key` from each case.

### Provider integration already threads session identity through request boundaries

- `src/provider/trait_def.rs` takes `session_id: Uuid` for each provider stream call.
- `src/provider/openai.rs` uses that id in backend headers for the ChatGPT Codex backend.
- The active prompt for each provider call is derived from the agent-owned session projection, not from UI state.

Implication:
- Durable resume should preserve the same session id if the product wants provider-visible continuity across reopened runs.
- If the product instead chooses to mint a new runtime id on resume, that would be a deliberate semantic break from the current session model and should be called out explicitly.

## Resolved Design Direction

### Project Resolution

- Define `Project` as the session-storage scope.
- When inside git, resolve project identity from the repository identity shared by linked worktrees.
- Use the canonical git common-dir path as the stable identity input for project hashing.
- Use the basename of the repository root as the human-readable name component for git-backed project keys.
- Outside git, resolve project identity from the canonical cwd.
- Use `basename(cwd) + hash(canonical cwd)` for the cwd fallback `Project Key`.

### Session Store Layout

- Store durable session records under the config-home tree, not the auth data-home tree.
- Concrete layout:

```text
$XDG_CONFIG_HOME/miso/sessions/{project}/{session_id}.json
~/.config/miso/sessions/{project}/{session_id}.json
```

- Each file stores one `Session Record`.
- Continue/resume lookup is project-scoped; there is no cross-project scan in the first slice.

### Session Record Shape

The durable record should wrap the agent-owned session with persistence metadata rather than invent a second transcript model.

Target shape:

```rust
pub struct SessionRecord {
    pub id: Uuid,
    pub branch: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub session: Session,
}

pub struct Session {
    pub id: Uuid,
    pub turns: Vec<Turn>,
    pub pending_user_turn_ids: Vec<TurnId>,
}

pub enum Turn {
    User(UserTurn),
    Assistant(AssistantTurn),
    Summary(SummaryTurn),
}

pub struct UserTurn {
    pub id: TurnId,
    pub started_at: DateTime<Utc>,
    pub ended_at: DateTime<Utc>,
    pub content: Vec<ContentBlock>,
}

pub struct AssistantTurn {
    pub id: TurnId,
    pub started_at: DateTime<Utc>,
    pub ended_at: Option<DateTime<Utc>>,
    pub items: Vec<Item>,
    pub status: TurnStatus,
}

pub struct SummaryTurn {
    pub id: TurnId,
    pub started_at: DateTime<Utc>,
    pub ended_at: DateTime<Utc>,
    pub summary: String,
}
```

Notes:

- `branch` means the branch at session creation time only.
- `branch` may be null when no branch can be resolved, such as detached HEAD or non-git fallback.
- `updated_at` determines what `miso -c` considers the latest session.
- `CallSettings` should move out of `Session` and into runtime agent state.
- Resume uses current config for future provider calls.

### Startup Behavior

- Plain `miso` always starts a new session.
- A new session file is not created until the first user turn is submitted.
- `miso -c` and `miso --continue` open the latest session in the current project.
- `miso -r <session_id>` and `miso --resume <session_id>` open the exact full-UUID session in the current project.
- If `-r` does not find a match in the current project, Miso returns a project-scoped not-found error rather than searching other projects.

### Runtime Session Ownership

- `main` resolves the current `Project` and constructs the `Session Store`, but it does not own session lifecycle after startup.
- The `Agent` owns the active `Session`, startup session selection, durable lifecycle persistence, and runtime session switching.
- The `UI` remains a projection consumer and `Agent Command` sender only; it must not load or persist `Session Record` files directly.
- Runtime session switching must cross the existing `Agent Command` seam so the current session can be interrupted and persisted before another session becomes active.

### Persistence Timing

- Persist user-authored turns immediately when submitted.
- Do not persist assistant text on every streaming delta.
- Persist assistant turns when they reach a terminal lifecycle state:
  - finalized;
  - interrupted by explicit cancel;
  - interrupted during clean shutdown while still streaming.
- On clean shutdown during streaming, mark the in-flight assistant turn interrupted, set `ended_at`, and persist the partial visible response text.
- If the user switches sessions while streaming, Miso must treat that like an interruption boundary: interrupt the active assistant turn, persist the partial visible response text, then load the requested session.

### Permissions

- Session record files use normal default file permissions for config files.
- The first slice does not force auth-style `0600` protections.

## Open Questions

None blocking.
