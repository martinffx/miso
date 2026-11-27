# Per-Session Context

Spec 1 of 4 for [ADR-0015](../../adr/0015-agent-daemon-and-client-protocol.md) (epic miso-qk46; tasks miso-qk46.2, miso-qk46.3). The specs that follow are daemon + protocol, TUI as a Client, and `miso acp`.

## Problem

- Miso resolves all project-dependent state once per process, from the launch cwd (`src/main.rs:202-317`). That state is the Workspace Root, Project, Instruction Files, Skill Catalog, Agent Catalog, shell and environment.
- This causes three problems today:
  - A Session resumed from a different directory runs against that directory's root, instructions and skills, not its own.
  - Git worktrees of one repository share a Project Key (`src/project.rs:23-34`), so `--continue` in worktree B can open worktree A's latest Session and run its tools against B's tree.
  - The Shell Tool inherits the whole process environment (`src/agent/tools/shell.rs:578-595`).
- The Agent daemon (spec 2) hosts Sessions from many Projects in one process, so it cannot use its own cwd or env for any of this.
- Who has the problem: every user who resumes or continues Sessions, and the daemon work, which depends on it.

## Scope

**In scope**
- A Session's origin (Workspace Root and Launch Directory) is stored in its Session Record.
- A Project Context is built per Live Session, holding:
  - Project
  - Client Environment
  - shell
  - Instruction Set
  - Skill Catalog
  - Agent Catalog
- The Session Store handle carries its Session Origin; one store root serves every Project.
- Session Record format v5, which still reads v4.
- `--continue` selects only Sessions whose Workspace Root is the current one.
- The Shell Tool spawns with the captured Client Environment and shell.

**Out of scope**
- The daemon, the protocol and transport, and the TUI as a Client. These are specs 2 to 4.
- Project-level Permission Rules and project-level Mode Prompts. Neither exists today; ADR-0015 names them, but no current requirement needs them.
- A cache of Project Contexts shared between Sessions.
- Changing the Session Store backend (JSON vs SQLite is decided in spec 2).

**Rollout:** this lands on `main` unconditionally, not behind the `daemon` Cargo feature. The changes make up the in-process path too, and apart from US-2 and the v5 record they change no behaviour.

## User Stories

- **US-1 (must):** As a user, a Session keeps the Workspace Root and Launch Directory it was created with.
  - Given a Session created in `repo/sub`, when I resume it by id from another directory of the same Project, then its tools run in its own Workspace Root, and its Instruction Files and Skills are discovered from `repo/sub`.
  - Given a stored Workspace Root that no longer exists, when I resume the Session, then startup fails with a typed error naming the path, and nothing falls back silently.
  - Given a stored Launch Directory that no longer exists (its Workspace Root does), when I resume the Session, then its Launch Directory becomes the current directory if that has the same Workspace Root (a nested worktree does not qualify), otherwise the Workspace Root, and the Session is saved with it on its next save (since the [Session Log](../2026-11-15-session-log/design.md), as a logged origin change).
  - Given a Session resumed from another directory, when I start `/new`, then the new Session takes the Live Session's origin, because its tools run there.
- **US-2 (must):** As a user, `--continue` resumes the latest Session whose Workspace Root is my current one.
  - Given Sessions in worktrees A and B of one repository, when I run `miso --continue` in B, then I get B's latest Session and never A's.
  - Given no Session with this Workspace Root, then I get the existing "no stored Session" error, which names the root.
- **US-3 (must):** As a user, my existing v4 Sessions still open.
  - Given a v4 record, when I resume or continue it, then its origin is taken from the current launch (today's behaviour).
  - The Session is written as v5 on its next save. (Superseded by the [Session Log](../2026-11-15-session-log/design.md): a v4 or v5 file is imported into a Session Log on first open.)
- **US-4 (must):** As a user, Shell Calls run with the environment and shell captured when the Session was made live.
  - Given a Live Session, when a Shell Call runs, then the child process sees exactly the captured Client Environment, and the interpreter is the shell resolved from it.
  - In-process, the Client Environment is the process environment at startup.
- **US-5 (must):** As a developer, one store root holds Sessions of any Project.
  - Given one store root and Session Store handles for two Projects, then each Session is written under its own `sessions/<project-key>/` directory and read back from there.
- **US-6 (must):** Without the `daemon` feature, Miso behaves as it does today, apart from US-2 and the v5 record.

## Constraints

- ADR-0003:
  - Parse the record at the boundary; downstream code never sees an origin-less record.
  - No correlated `Option`s.
  - Test through public seams with real temp directories and git.
- ADR-0011: the Session is immutable published data. The Project Context is not part of it (it is not data, and it would defeat ADR-0012 change detection).
- ADR-0002: Session Store directories and files stay private.
- The environment is never persisted (ADR-0015).
- The `make lint` and `make test` gates cover both the default build and `--all-features`.

## Context

### Research

| Concern | Existing solution | Decision | Current requirement |
|---|---|---|---|
| Workspace Root | `Project::resolve()` reads the process cwd (`project.rs:44-66`). `workspace_root(launch)` returns the git root or the cwd (`project.rs:80-82`). The root is baked into `ShellTool`, the file tools and `WorkspaceScope` (`loop_task.rs:166-213`, `app.rs:234-238`). | modify: resolve from an explicit directory; build per Live Session | US-1 |
| Launch Directory | Not a named concept. The cwd drives Instruction discovery (nearest ancestor with an instruction file, `instructions.rs:121-187`) and Skill discovery (cwd up to the git root, `skills.rs:95-130`). | new: stored in the origin | US-1 |
| Agent Catalog | `AgentCatalog::load(config_path, workspace_root)` in `main.rs:226`, threaded through `AppOpts` → `MisoApp` → `MisoAgent` → `CoordinatorConfig` / `LoopEnv` (`definitions.rs:169-187`) | modify: built by the Project Context | US-1 |
| Instruction Set | `load_startup_instruction_set` (`main.rs:320-346`) → `LoopEnv.instruction_set`, snapshotted into children (`loop_task.rs:782`) | modify: built by the Project Context | US-1 |
| Skill Catalog | `SkillCatalog::discover(home, launch, git_root, limits)` (`main.rs:247`). Its read roots feed the file tools (`loop_task.rs:180-188`); also used by the UI slash catalog. | modify: built by the Project Context | US-1 |
| Shell and environment | `resolved_shell()` reads `$SHELL` (`agent/shell.rs:189-194`). `spawn_shell` inherits the process env (`tools/shell.rs:578-595`). | modify: Client Environment captured per Live Session; shell resolved from it; spawn with an explicit env | US-4 |
| Session Store | Bound to one `Project` at construction (`session_store.rs:100-114`); `project_dir()` is `sessions/<key>` (395-397) | modify: the handle carries its Project and Session Origin | US-5 |
| Session Record | `miso-session-v4`; stores `branch` only, no origin (`session_store.rs:11-60`). `parse_record` rejects unknown formats (515-529). The v3→v4 bump dropped v3. | modify: v5 adds `origin`; v4 still read | US-1, US-3 |
| Startup modes | `validate_startup`: Continue uses `store.latest()` across the Project Key; Resume reads `sessions/<launch key>/<id>.json` (`live_session.rs:81-124`) | modify: Continue filters by Workspace Root; the origin comes from the record | US-2 |
| Child Sessions | Share the root's tools (and with them its root and shell) and the store clone; instructions are snapshotted (`loop_task.rs:272-389`, `subagents.rs:25-85`) | reuse: share the parent's Project Context | US-1 |
| Config, Mode Prompts, auth | User-level only: `miso.toml`, `prompts/*.md`, `MISO_*` env (`config.rs:488-625`) | reuse: stay process-wide (daemon-wide later) | — |
| Permission Rules | Defaults, user config and Session rules only (`shell_permissions.rs:1-6`) | reuse: unchanged; `WorkspaceScope` takes the context's root | — |

### Gotchas

- `Project::resolve` reads `std::env::current_dir()` itself instead of taking main's cwd.
- The UI field `current_working_directory` actually holds the Workspace Root (`app.rs:69`).
- Children get an empty Skill Catalog but share the root's `SkillTool` (`loop_task.rs:388`). This is unchanged.
- `instructions.rs:327` falls back to `std::env::current_dir()` for relative paths. Origins are always absolute and canonical, so this path is never taken.
- About 150 test constructors build `SessionStore` / `Project` directly (heaviest: `live_session/tests.rs`, `session_store/tests.rs`, `loop_task/tests.rs`, `loop_task/harness.rs`, `tests/agent_loop/common.rs`).

## Architecture

### Domain model (in `src/project.rs`, which owns Project)

- **`SessionOrigin { workspace_root, launch_directory }`**: a value object of two canonical absolute paths, persisted in the Session Record.
  - `SessionOrigin::from_launch(dir)` resolves the Workspace Root from an explicit directory: the git root, or the directory itself outside git. This is today's `Project::resolve` logic with the cwd as a parameter.
- **`ClientEnv`**: the captured environment variables, an ordered map of `OsString` keys and values.
  - `ClientEnv::capture()` reads the process env. It is used in-process; spec 2 fills a `ClientEnv` from the wire.
  - The shell is resolved from its `SHELL` (falling back to `/bin/sh`), never from `std::env`.
- **`UserPaths { config_path, home }`**: the user-level inputs to discovery.
- **`ProjectContext`**: plain data once built.
  - Fields:
    - `origin`
    - `project` (key and branch, resolved from the Workspace Root)
    - `env`
    - `instructions`
    - `skills`
    - `agents`
  - `ProjectContext::resolve(origin, env, &UserPaths, &ToolLimits, current_dir: &Path)` is the only IO. It reuses:
    - `AgentCatalog::load(config_path, workspace_root)`
    - `SkillCatalog::discover(home, launch_directory, git_root, limits)`
    - `discover_global_instruction_files` and `discover_project_instruction_files(launch_directory, git_root)`
  - If the Workspace Root does not exist, resolution fails with a typed error.

### Flow

- **New Session:**
  1. `main` builds `SessionOrigin::from_launch(cwd)` and `ClientEnv::capture()`.
  2. `ProjectContext::resolve` builds the context.
  3. `MisoApp` / `MisoAgent` take one `Arc<ProjectContext>` in place of `workspace_root`, `shell`, `instruction_set`, `skills`, `catalog` and the store's Project.
- **Continue / Resume:**
  1. `LiveSession::validate_startup` reads the stored Session once and returns its origin and a `StartupTarget { model, session: New | Stored(id) }`. Continue is resolved to an id here, so a second read cannot pick a different Session.
  2. The target's origin (for v4, the launch origin; a missing Launch Directory is replaced by the current directory if inside the Workspace Root, else by the Workspace Root) and the current `ClientEnv` go into `ProjectContext::resolve`.
  3. `LiveSession::start` takes the target's `StartupSession` and opens the Session's log by id.
- **Agent:** only `MisoAgent::new` / `spawn` read the context. They feed it to `runtime_tools`, `WorkspaceScope::new`, the Instruction Set, the Skill Catalog and the Agent Catalog. The loop entry points, `LoopEnv`, `CoordinatorConfig`, `LaunchContext` and the children are unchanged; children already share the root's tool registry, which holds the root, env and shell.
- **Session Store:** stays a cheap handle per Live Session. It is built from the context with the Project and the Session Origin, and it is cloned to children as today. New Session Logs (`/new`, children) take the handle's origin. (The Saver is gone: see the [Session Log](../2026-11-15-session-log/design.md).)
- **Shell Tool:** `spawn_shell` runs `context.shell -c` with `env_clear().envs(context.env)` and `current_dir(workspace_root)`.
- **UI:** still receives the Workspace Root and the Skill Catalog through `MisoApp` in-process. Spec 3 moves this to the protocol.

### Where things live

- **Business rules:**
  - `SessionOrigin::from_launch` (root rule)
  - the store's Continue filter
  - the record parser (v4 → origin)
- **IO:**
  - `ProjectContext::resolve` (filesystem, git)
  - `SessionStore` (files)
  - `spawn_shell` (process)
- **Untrusted input parsed at the edge:**
  - a v4 or v5 file → `SessionRecord` (`parse_record`, given the launch origin for v4); since the Session Log this is the import path only
  - `ClientEnv` (captured once)

### Test seams

- `ProjectContext::resolve` / `SessionOrigin::from_launch` on temp directories with `git init`, covering:
  - a nested launch directory
  - two worktrees of one repository
  - no git
  - a missing root
- `SessionStore` public API across two Projects; v5 round trip; a v4 fixture read with the launch origin.
- Shell Tool: a Shell Call printing its environment sees only the captured `ClientEnv`.
- `LiveSession::validate_startup`: Continue across two worktrees; Resume from another directory keeps the origin; missing root error.
- The loop harnesses (`loop_task/harness.rs`, `tests/agent_loop/common.rs`) are unchanged, since the loop does not take the context. `MisoAgent` / `MisoApp` tests build one through `resolve` on a temp directory with temp `UserPaths`, so no test reads the developer's real files. There is no test-only constructor.
- Recovery: a v4 root with an unsettled v4 child is recovered, and both files are v5 and carry the origin.

## API Design

- No CLI, flag or protocol changes.
- `ProjectError` gains `MissingWorkspaceRoot(path)`, surfaced as `StartupError::Project`.
- `NoStoredSessionForWorkspaceRoot` (renamed from `NoStoredSessionForProject`) means that no Session has the current Workspace Root, and its message names the root.
- `SessionStore`:
  - stays a handle of the store root, the Project and the Session Origin. The method signatures are unchanged.
  - the handle's origin is the v4 fallback on read and the origin of every record it writes.
  - `latest` returns only records whose Workspace Root equals the handle's.
  - one handle per Project already writes to its own `sessions/<key>/`; a daemon creates one handle per Live Session.
- `LiveSession::validate_startup` returns the origin and a `StartupTarget`, and `start` takes its `StartupSession`.
- `startup::resolve_startup(config_root, &UserPaths, ClientEnv, &ToolLimits, launch_dir, mode)` is the one composition used by `main` and the app tests. It runs validate → `ProjectContext::resolve` and returns `Startup { store, target, context }`; the store and the context carry the same origin by construction. `StartupError` is `Project(ProjectError) | Session(LiveSessionError)`. `main` maps a missing Workspace Root to a not-found startup error naming the path.

## Data Model

Session Record v5:

```json
{
  "format": "miso-session-v5",
  "origin": {
    "workspace_root": "/abs/canonical/repo",
    "launch_directory": "/abs/canonical/repo/sub"
  },
  "branch": "main",
  "created_at": "...",
  "updated_at": "...",
  "session": { "...": "unchanged" }
}
```

- Origin paths are plain strings when UTF-8; a non-UTF-8 path is stored as the reversible `unix-bytes:<hex>` form and decoded on read.
- Child records under `<id>/children/` carry the root Session's origin.
- **Reading:**
  - `parse_record` accepts v4 and v5.
  - v4 gets the current launch origin at the boundary.
  - Unknown formats stay `UnsupportedFormat`.
- **Writing:** superseded by the [Session Log](../2026-11-15-session-log/design.md). Miso no longer writes v5 files: a v4 or v5 file is imported into `<id>.jsonl` on first open and removed, and the log's first line carries the origin. There is no batch migration.
- **Fixtures:** regenerate the golden fixtures as v5 and keep one v4 fixture for the read path.
- **Layout:** `sessions/<project-key>/<id>.json` is unchanged.
- **Downgrade:** an older Miso skips v5 records as unsupported, the same rule as today.

## Terminology

- **Launch Directory** (new, root `CONTEXT.md`): the directory a Session was created from. Instruction Files and Skills are discovered from it.
- **Session Origin** (new): a Session's Workspace Root and Launch Directory, stored with it.
- **Project Context** (new): everything resolved from a Session Origin and Client Environment for one Live Session.
- **Client Environment** (new): the environment variables captured for a Live Session, never stored.
- **Continue** (changed): open the most recent Session whose Workspace Root is the current one.
- Each `CONTEXT.md` entry lands in the change that introduces the term. `src/agent/CONTEXT.md` and ADR-0011 (which say older records are never migrated) and ADR-0015 are reworded in the implementation change. ADR-0015 should not list project Permission Rules or Mode Prompts as resolved per Session until they exist.

## Trade-offs

- **Rejected:**
  - Storing the context on the published Session: it bloats the immutable value and its change detection.
  - A daemon-wide context cache keyed by root: YAGNI.
  - Optional fields without a format bump: `Option` paths everywhere.
  - `&Project` on every store call: about 240 call sites, plus a fallback origin on every read, for no current requirement. A handle per Live Session already serves many Projects.
  - Threading the context into the loop and the children: they never read the origin, env or shell, which the tool registry already captures.
  - Dropping v4: users lose existing Sessions.
- **Why this wins:** one seam, `ProjectContext::resolve`, that the daemon calls unchanged with a client's directory and environment. In-process behaviour stays as today.
- **Known limitations:**
  - Discovery uses the canonical Launch Directory. A cwd reached through a symlink can find different ancestor `AGENTS.md` files than today. This is intended.
  - A Session continued from v4 is stamped with the current origin when it is imported, even if it was created in another worktree.
  - Catalogs are re-discovered on resume, so edits made since are picked up. They are not a snapshot.
  - A resumed Session gets the current environment, not its original one.
  - v4 files match any root under `--continue` until they are imported into a Session Log.
  - The Shell Tool no longer sees variables set on the process after startup. In-process this is identical, since nothing sets them.
  - The diff is large and mostly mechanical, because about 150 test constructors change.

## Open Questions

None.
