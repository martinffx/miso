# Session store and config

Decisions: ADR-0002 (private permissions), ADR-0011 (a Session changes only by Session Events, saved in an append-only Session Log), ADR-0006 (older sessions are not migrated), ADR-0003 (parse at the boundary). Design: `docs/specs/2026-11-15-session-log/design.md`. User docs: `docs/usage.md`.

## Session store

- Each Session is a Session Log: JSONL at `<config dir>/sessions/<project key>/<id>.jsonl`, a child at `<root id>/children/<id>.jsonl` (`SessionStore::log_path`, `child_log_path`). One `LogLine` (`crates/core/src/session_log.rs`) per `SessionEvent`: `seq` from 1 with no gap, `at`, optional `request_id`, and `end: true` on the last line of each commit. Line 1 is always `Created`, carrying the whole Session; a `Created` anywhere else is `Corrupt`.
- `SessionLog::open_writer` takes an exclusive `flock` (`LogError::Locked`, shown as "Session <id> is open in another Miso process"), drops a torn last line or an unfinished last commit, replays every line through `Session::fold` and validates once at the end (`Session::update` is test-only). With no `.jsonl` but a v4/v5 `<id>.json`, it imports that file (`RawV4Record`/`RawV5Record` via `parse_record`) into a log whose `Created` line's `at` is the file's `updated_at`, then removes the `.json`. Any other format is `SessionStoreError::UnsupportedFormat`, skipped and never rewritten. `read_log` takes no lock and serves listing, `latest()`, `children()` and tests; `StoredSession` is only the read result (Session plus origin, branch and times from the log).
- A writer thread appends each commit as one batch and fsyncs at turn and tool settle points and on flush; `Drop` and a child's completion wait for the flush. A write error truncates to the last good line and poisons the log. Directories `0700`, files `0600`, symlinks refused (ADR-0002).
- `LiveSession` owns the log: `StartupSessionMode::{New, Continue, Resume(Uuid)}` selects `latest()` or `read()`, `validate_startup` resolves the Session once into a `StartupTarget` (origin, Model ID, id) and `start` opens its log; `startup::resolve_startup` composes store, target and Project Context so their origins agree. A replaced Launch Directory is logged as `SessionSet(Origin)` and readers use the latest one. CLI: `--continue` and `--resume <id>` in `src/cli.rs`. Project identity (`ProjectKey`, branch, workspace root) is `crates/core/src/project.rs`.
- A Session field that older builds cannot read (Yolo Mode, `SessionField::McpRules`) is a downgrade cost: record it in the ADR and on the `MIN_SUPPORTED` comment in `crates/daemon/client/src/protocol.rs`; logs without the field load unchanged.
- Changing the logged shape: events are the stored form, so a change to `SessionEvent`, `LogLine` or a serialised Session type is a session-format change. Add a case to `crates/agent/session/src/session_store/log_tests.rs`; the v4/v5 import fixtures under `crates/agent/session/src/session_store/fixtures/` and `golden_tests.rs` must keep passing. A breaking change needs a `feat!` or `refactor!` commit (ADR-0006).

## Config

- `config_path()` is `$XDG_CONFIG_HOME/miso/miso.toml`, else `~/.config/miso/miso.toml`; logs go to `log_path()` in the state dir. `Config::load_from` parses `RawConfig` into `Config` (`crates/core/src/config.rs`, tests `crates/core/src/config/tests.rs`). Unknown or removed keys are errors with a message (`removed_config_key_error`). Environment overrides: `MISO_PROVIDER`, `MISO_MODEL`, `MISO_THEME`, `MISO_LOG_LEVEL`, `MISO_REASONING_EFFORT`.
- Sections: `[permissions]` (`shell`, `read_roots`, `mcp`), `[agents]` (`max_concurrent`), `[tools.limits]` (`ToolLimits`), `[mcp.servers.<name>]` (`McpConfig`, `crates/core/src/config/mcp.rs`: read from `toml::Value`, never serde; a bad entry is an `McpProblem` and never fails the load; `Config::mcp` is never part of Saved Defaults because definitions can hold secrets). A new key needs a field on `RawConfig`, a default, validation in `TryFrom`, a test, and a line in `docs/usage.md`.
- Themes: `crates/ui/components/src/theme.rs` (`default_theme`, `catppuccin_theme`, `dracula_theme`, `gruvbox_theme`, `solarized_theme`); the set is documented in `AGENTS.md` and `docs/usage.md`. A new theme also needs a `ThemeName` variant (`crates/core/src/config/theme_name.rs`). `/theme` previews one for the run.
- Modes: built-in `code` and `plan` prompts are `crates/core/src/prompts/code.md` and `plan.md` (`crates/core/src/prompt.rs`, `PromptModeRegistry`); extra Modes are Markdown at `<config dir>/prompts/<mode-id>.md`, loaded by `Config::load_prompt_mode_registry`.

## Instructions, skills and agents

- Instruction files: `INSTRUCTION_FILENAMES` is `AGENTS.md`; `discover_global_instruction_files` and `discover_project_instruction_files` (`crates/core/src/instructions.rs`) build the `InstructionSet` rendered into System Context.
- Skills: `SkillCatalog::discover` (`crates/core/src/skills.rs`) reads `~/.agents/skills` and each `.agents/skills` from the git root down to the launch directory. Invalid ones are `SkillDiagnostic`s, not fatal. The `skill` tool is `crates/agent/tools/src/tool/skill.rs`; `/skill:name` forces a Skill over a same-name built-in.
- Agent definitions: see `agent.md`.

## Slash commands

- Built-ins are a static table in `crates/core/src/command/registry.rs` (`BUILTIN_COMMANDS`, `SlashCommandId`); `recognize`, `lookup_skill` and `skill_command_name` resolve input; `parser.rs` splits it.
- The UI sends raw text; the Agent resolves it in `crates/agent/loop/src/command/submission.rs` (`builtin_for` maps `SlashCommandId` to `Builtin`) and handles it in `handle_submission`. Picker data is built in `crates/ui/views/src/slash/catalog.rs`.
- Add a built-in: add the `SlashCommandId` and table row, map it in `builtin_for`, add a `Builtin` variant in `crates/core/src/protocol.rs` only if the Agent must act on it (a pure-UI built-in maps to `ClientOnly` and the Client resolves it itself), handle it in the UI, and extend `registry_contains_all_v1_builtins` and `every_builtin_and_alias_maps_to_its_command`. Mention it in `docs/usage.md`.
