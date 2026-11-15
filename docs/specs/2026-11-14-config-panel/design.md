# Config Panel

## Revision (2026-11-15): Config Prompt replaces the Config Panel

> This revision supersedes the full-screen Config Panel described below. The sections below are kept as history; where they disagree, this section wins.

- **Surface.** `/config` opens the **Config Prompt** in the prompt band on the shared `PromptPanel` (`src/ui/realm/components/config_prompt.rs`), like question and permission prompts. It replaces the Composer, not the frame. There is no Config base on the Screen.
- **Tabs.** Four: **General** (theme, max agents, log level, git timeout), **Model** (provider with credential status, model, effort, mode), **Permissions** (`miso.toml` shell rules and read roots, with + Add / Remove) and **Tools** (the 24 tool limits). The Status and Agents tabs are dropped.
- **Interaction.** Each tab is a form of `field: value` rows. Enter on a list field shows its values; on a number field or + Add it opens the inline editor, and invalid input shows an error under it. Esc goes back one step, then closes. No filter.
- **Locks and failures.** Env-locked fields read "set by VAR" with a tab banner. A failed save shows a "Not saved: ..." banner.
- **New keys saved.** Tool limits, permission lists (`shell`, `read_roots`) and `file_reference_git_timeout_ms`, in addition to the original six. Restart-only: max agents, log level, git timeout, permission lists, tool limits.
- **`/permissions` and `/agents` restored.** They behave as on `main` again: `/permissions` opens the permissions page, `/agents` the child agents picker; Down in an empty Composer opens the picker. They no longer open Config tabs.
- **Unchanged.** Agent-owned config, `Command::SetSetting`, Saved Defaults, Env Locks, and `/theme /model /provider /mode` staying session-only. Approved screens: `design/storybook/src/components/config_prompt.stories.tsx`.

## Problem
- Miso's settings live in `miso.toml`, which is read once at startup. To change a default, the user has to find and hand-edit the file, then restart.
- The `/theme`, `/model`, `/provider` and `/mode` pickers change only the running session. Nothing persists.
- Settings, status, permission rules and child agents are spread across separate commands, with no single place to see them.

## Scope
- **In scope:**
  - A tabbed `/config` Config Panel with Settings, Status, Permissions and Agents tabs.
  - Six settings can be edited: theme, model, mode, reasoning effort, log level and max concurrent agents. An edit applies live where possible and is saved to `miso.toml`, keeping comments.
  - Env-overridden settings are locked.
  - `/permissions` and `/agents` open their tab.
- **Out of scope:**
  - The Usage tab and token tracking (separate spec).
  - Tool limits and editing permission rules in the file.
  - Per-project config (belongs to the daemon epic, miso-qk46).
  - Changing the `/theme`, `/model`, `/provider` and `/mode` pickers, which stay session-only.
  - Live re-apply of log level and max concurrent agents.

## User Stories
- **US-1 Open the Config Panel** (must). As a user, I want one place to manage Miso, so that I don't have to hunt for commands or files.
  - Given the composer is idle, when I submit `/config`, then a full-screen Config Panel opens on the Settings tab, with the tab names shown across the top.
  - Tab and Shift+Tab switch tabs. When focus is on the tab row (↑ from the first row), ←/→ also switch tabs.
  - Esc closes the Panel.
  - A permission or question prompt that arrives while the Panel is open shows in the prompt band.
- **US-2 Browse and filter settings** (must).
  - The Settings tab shows one row per setting with its Saved Default.
  - Typing filters rows by name. Esc clears the filter, and a second Esc closes the Panel.
- **US-3 Change a setting and keep it** (must). As a user, I want my choice to persist, so that the next session starts the way I left it.
  - Enter on a row opens a value choice:
    - a list for theme, model, mode, effort (including "default") and log level;
    - a number of at least 1 for max concurrent agents, where invalid input shows an inline error.
  - Choosing applies the value to the running session (theme, model, mode, effort) and saves it to `miso.toml`, keeping comments and layout.
  - Log level and max concurrent agents are saved, and their rows are marked "applies on restart".
  - A refused or failed live change (e.g. a cross-provider switch mid-turn) saves nothing and shows the error.
  - A failed save (unwritable or unparseable file) shows the error on the row. The live change still applies.
- **US-4 Env-locked settings** (must).
  - Given `MISO_THEME`, `MISO_MODEL`/`MISO_PROVIDER`, `MISO_LOG_LEVEL`/`RUST_LOG` or `MISO_REASONING_EFFORT` is set, that row shows the effective value dimmed, with "set by <VAR>", and Enter does nothing.
  - The Agent also refuses the change.
- **US-5 Status tab** (should).
  - Read-only: Miso version, config path, this session's provider and model, mode, reasoning effort, auth source, workspace root and session id.
- **US-6 Permissions tab** (must).
  - It behaves exactly like today's `/permissions` panel.
  - `/permissions` opens the Config Panel on this tab.
- **US-7 Agents tab** (should).
  - Lists this session's child agents with their status.
  - Enter opens the existing Inspector, and Esc returns to the tab.
  - `/agents` opens the Config Panel on this tab. The Agents picker Modal is removed.

## Constraints
- ADR-0008: the UI never does provider or file IO for the Agent's concerns. It talks to the Agent only through Commands and the published Session.
- ADR-0011/0012: Session changes are copy-on-write, and `Same` detects them by pointer. Live-only state stays out of the Session record.
- ADR-0014: components own their local state and select from the stores. Each frame step runs only when its slice moved.
- ADR-0003: parse at the boundary, and use enums for real states.
- ADR-0007: TUI only, keyboard first.
- `make lint` and `make test` must pass.

## Context
- **Config load:**
  - `Config::load_from_env` (`src/config.rs:488-570`) parses `miso.toml` and then applies the env overrides `MISO_PROVIDER`, `MISO_MODEL`, `MISO_THEME`, `MISO_LOG_LEVEL` and `MISO_REASONING_EFFORT`.
  - It doesn't record where each value came from.
  - The only write is `write_default_config` (`:729`). The dependency is `toml = "0.8"` (no `toml_edit`).
- **Startup hands-off:**
  - The Agent gets model, mode and effort through `CallSettings` (`src/main.rs:95-97`), `max_concurrent` copied into the coordinator (`src/app.rs:100`, `src/agent/subagents.rs:81`), and tool limits, rules and the Mode registry.
  - Theme goes to the UI (`src/main.rs:382`). Log level goes to `init_tracing` (`src/main.rs:102-127`), with no reload handle.
- **Live changes today:**
  - `Command::SetModel` goes through `set_model_when_idle` / `set_model_while_running` and then `apply_set_model` (`src/agent/loop_task.rs:1640-1700`).
  - `Command::SetMode` goes through `apply_set_mode` (`:1775`).
  - Theme changes are UI-only, through `apply_theme` and `refresh_themed_components` (`src/ui/realm/model.rs:2823-2857`).
  - Reasoning effort has no runtime path.
- **Slash commands:**
  - The registry is `src/command/registry.rs`.
  - The Agent resolves commands into a `Builtin` (`src/agent/command/submission.rs:64-76`, `src/agent/protocol.rs:127-158`).
  - The UI handles the `Builtin` in `finish_accepted_submission` (`src/ui/realm/model.rs:1742`).
- **Screen:**
  - `Base{Root, Inspector, Permissions}` and `Keys` are derived in `src/ui/store/screen.rs:22-81`.
  - Focus is set in `sync_focus` (`model.rs:1622`) and drawn in `view()` (`:3193`).
  - The `/permissions` panel is `src/ui/realm/components/permissions.rs` plus `src/ui/views/permissions.rs`.
  - `/agents` is a picker that opens the Inspector (`src/ui/realm/agents.rs:309-355`).
  - There's no tabs widget.
- **Live-only Session state:** `LiveState` (`src/agent/types/live.rs:37`, `#[serde(skip)]`) already carries the mode, errors and children.
- **Status facts:**
  - Version, cwd, model, mode and session id are already available to the UI.
  - The auth source (`ResolvedAuth`, `src/auth.rs:291`) is dropped after startup.
- **Errors:** the Agent reports refusals through `send_error`, which the UI shows from `live.error`.
- **Test patterns:**
  - Component tests: `components/permissions.rs:190-410` (keys in, sent Commands and lines out).
  - Harness tests: `UiHarness` in `src/ui/realm/model/tests.rs` (frames through `TestBackend`).

### Research
| Concern | Existing solution | Decision | Current requirement |
|---|---|---|---|
| Open via slash command | Registry → `Builtin` → `finish_accepted_submission` | modify (`config`, `Builtin::OpenConfig`) | US-1 |
| Full-screen Panel + focus | `Base`/`Keys` in `store/screen.rs` | modify (`Base::Config(ConfigTab)` replaces `Permissions`) | US-1 |
| Tab row | none | new | US-1 |
| Permissions tab | `PermissionsPanel` (now `PermissionsBody`) | reuse as tab body | US-6 |
| Agents tab | Agents picker → Inspector | modify (list in tab; picker removed) | US-7 |
| Theme apply | `apply_theme` | reuse (the Settings tab applies it, then saves) | US-3 |
| Model apply | `set_model_*` rules | reuse | US-3 |
| Mode apply | `apply_set_mode` | reuse | US-3 |
| Effort apply | none | new (`Session::set_reasoning_effort`) | US-3 |
| Log level / max concurrent apply | fixed at startup | reuse (save only, restart) | US-3 |
| Env provenance | lost at load | modify (return env locks) | US-4 |
| Save to `miso.toml` | none | new (`toml_edit`) | US-3 |
| Publish config | `LiveState` | modify (`config` field) | US-2/3/4 |
| Status facts | metadata + Session; auth source dropped | modify (`auth_source` label) | US-5 |

## Terminology
- **Config Panel**: the full-screen tabbed Panel opened by `/config`, `/permissions` and `/agents`.
- **Tab**: one body of the Config Panel (Settings, Status, Permissions, Agents). It is not a Screen and not a Modal.
- **Saved Default**: a setting's value in `miso.toml`, used when a new session starts. It differs from the session's current value after a session-only picker choice or on a resumed session.
- **Env Lock**: an environment variable that overrides a Saved Default, which makes its row read-only.
- Use the existing terms Panel, Modal, Screen, Inspector and Agent Store. Avoid "overlay", "page" and "preferences".

## Architecture
Approach B: the Agent owns config. It publishes `ConfigState` in the Session's live-only state, applies changes, and saves the file. The UI sends `SetSetting` and draws what is published.

1. **`config` (functional core plus file edge)**
   - Typed `Setting`/`SettingKey`, `SavedDefaults` and `ConfigState`.
   - `load_from_env` also returns the Env Locks. `RUST_LOG` locks LogLevel.
   - Pure `edit::set(doc, &Setting) -> Result<String>` with `toml_edit`. It keeps comments and creates `[agents]` if it's missing.
   - `edit::save(path, &Setting)` re-reads the file, edits it, writes and syncs a temp file and renames it into place, then returns the Saved Defaults read back from what it wrote. It writes through a symlink (even a dangling one), refuses a read-only file, and keeps the comments above any key it removes. A missing file is first created from `default_config_toml()`.
2. **Agent**: `Command::SetSetting(Setting)`.
   1. An Env-Locked key is refused through `send_error`.
   2. It applies the change live: Model through the existing `set_model_*` rules, Mode through `apply_set_mode`, ReasoningEffort through `ModeState.settings` plus `Session::set_reasoning_effort`. Theme, LogLevel and MaxConcurrentAgents get no live action.
   3. A refusal or failure stops here, and nothing is saved.
   4. Otherwise it queues `edit::save` on `spawn_blocking` and returns at once; saves run one at a time, so the loop never waits on disk. When a save finishes, a loop arm publishes `live.set_config(...)` with the returned `saved`, or with `save_error` set.
   - Slash resolution:
     - `/config` returns `OpenConfig(Settings)`.
     - `/permissions` returns `OpenConfig(Permissions)`, replacing `OpenPermissions`.
     - `/agents` returns `OpenConfig(Agents)`, replacing `OpenPicker(Agents)`.
3. **UI**
   - `Base::Config(ConfigTab)` and `Keys::Config` replace `Permissions`. Add `Id::Config`, and add the Config Panel to `refresh_themed_components`.
   - The `ConfigPanel` component owns the active Tab and the tab row, and delegates keys to the active body:
     - **Settings tab**: local state is `Browsing{filter, selected} | Choosing{key, options, selected} | EnteringNumber{text, error}`. It reads `live.config()` and sends `SetSetting` through the Agent Store. Locked rows are dimmed and inert. Restart-only rows are marked. A `save_error` shows on its row.
     - **Status tab**: a pure view over the Session, `live.config().path` and `StartupSelectionMetadata.auth_source`.
     - **Permissions tab**: the existing permissions panel, as `PermissionsBody` in `components/config/permissions.rs`. Its Esc closes the Config Panel.
     - **Agents tab**: a list from `live.children`. Enter opens the Inspector, and leaving the Inspector returns to `Base::Config(Agents)`.
   - A theme choice is applied by the Settings tab through `apply_theme` (`UiMsg::ApplyTheme`), and `SetSetting(Theme)` only saves it. There is no theme frame step: one would override `MISO_THEME` at startup and undo a `/theme` pick after `/clear`. The `/theme` picker stays session-only.
4. **Wiring**: `main.rs` and `app.rs` build `ConfigState` from the load and pass it to `MisoAgent::new`, which publishes it on the root. The Agent saves to the published `ConfigState.path`. They also pass the auth source label into `StartupSelectionMetadata`.

**External seams (where untrusted input is parsed):** `miso.toml` at load (existing) and again at save, where a parse failure becomes `save_error`. Number entry is parsed to `NonZeroUsize` in the Settings tab.

**Test seams**
- `edit::set`: string in, string out. Covers comment preservation, table creation and removing the effort key.
- `edit::save`: against a temp dir.
- Agent: send `SetSetting` through the command channel against a temp file, and assert on the published `live.config()`, `live.error` and the file contents. Covers locked keys, a mid-turn cross-provider refusal, and save failure.
- `ConfigPanel`: keys in, sent Commands and drawn lines out, using the permissions-panel test pattern.
- `UiHarness`: `/config`, `/permissions` and `/agents` open the right Tab. Covers a prompt over the Panel and a theme choice applying live.

## API Design
```rust
// src/agent/protocol.rs
Command::SetSetting(Setting)
Builtin::OpenConfig(ConfigTab)                 // replaces Builtin::OpenPermissions
pub enum ConfigTab { Settings, Status, Permissions, Agents }

// src/config.rs
pub enum SettingKey { Theme, Model, Mode, ReasoningEffort, LogLevel, MaxConcurrentAgents }
impl SettingKey { pub fn applies_on_restart(self) -> bool } // LogLevel, MaxConcurrentAgents
pub enum Setting {
    Theme(String), Model(ModelId), Mode(String),          // Theme and LogLevel stay String: log_level
    ReasoningEffort(Option<Effort>), LogLevel(String),    // accepts any tracing filter today
    MaxConcurrentAgents(NonZeroUsize),
}
pub struct SavedDefaults { theme, model, mode, reasoning_effort, log_level, max_concurrent_agents }
pub struct ConfigState {
    pub saved: Arc<SavedDefaults>,
    pub env_locks: Arc<BTreeMap<SettingKey, EnvLock>>,  // EnvLock { var: &'static str, value: String }
    pub path: Arc<Path>,
    pub save_error: Option<Arc<(SettingKey, String)>>, // cleared on next successful save
}
pub fn save(path: &Path, s: &Setting) -> Result<SavedDefaults, ConfigError> // config::edit
mod edit { pub fn set(doc: &str, s: &Setting) -> Result<String, ConfigError> }

// src/agent/types
LiveState::config() -> Option<&Arc<ConfigState>>; LiveState::set_config(..) // root Session only
Session::set_reasoning_effort(Option<Effort>)

// src/ui
StartupSelectionMetadata.auth_source: String; Id::Config; Base::Config(ConfigTab)
```
- `Same` for `ConfigState` compares its `Arc`s by pointer.
- **Errors:**
  - A locked key, or a refused or failed live change, goes through `send_error` and shows in `live.error`.
  - A save failure goes into `ConfigState.save_error` and shows on the row.

## Data Model
| Setting | `miso.toml` key | Written value |
|---|---|---|
| Theme | `theme` | `"catppuccin"` |
| Model | `model` | `"openai/gpt-6.1-sol"` |
| Mode | `mode` | `"code"` |
| ReasoningEffort | `reasoning_effort` | `"high"`; key removed for None |
| LogLevel | `log_level` | `"debug"` |
| MaxConcurrentAgents | `[agents] max_concurrent` | `4` |

- No migration: existing files stay valid.
- New dependency: `toml_edit`.
- Nothing about config is added to the Session record, because `LiveState` is `serde(skip)`.

## Trade-offs
- **Agent-owned config over a UI Config Store.**
  - All file IO stays below the UI, and it suits the daemon epic (miso-qk46), where Clients share no memory. A process hosting several root Sessions would need one process-wide config owner (miso-qk46.28).
  - The cost is that the Agent carries Theme and LogLevel, which it never uses, and the protocol grows by one Command and one Builtin variant.
  - Amend ADR-0014's "no config store until a second `miso.toml` field needs one" to say that config is published by the Agent.
- **The Settings tab shows Saved Defaults, not session values.** After a session-only `/model` pick, the Settings tab and the Status tab differ. That's honest, though it may surprise; mirroring session values would conflate two different things.
- **Every save re-reads the file**, so external edits survive, except for the key being written. If two Miso instances save the same key, the last write wins, with no locking.
- **Log level and max concurrent agents** take effect only after a restart.
- **The Agents picker Modal is removed.** `/agents` now opens the Agents tab. Its other two behaviours move there: ↓ in an empty Composer opens the tab when child agents exist, and Space hides or shows a child.
- **Saving the model removes the legacy top-level `provider` key**, so the saved model is not reinterpreted under another provider.

## Open Questions
- None blocking. The wording of the Status tab's auth source label, such as "OAuth (stored)", "OPENAI_API_KEY (env)" or "OAuth → API key fallback", can be settled during implementation.

