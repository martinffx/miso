# Session store and config

Decisions: ADR-0002 (private permissions), ADR-0011 (saving is best effort, background), ADR-0006 (older sessions are not migrated), ADR-0003 (parse at the boundary). User docs: `docs/usage.md`.

## Session store

- `SessionStore` (`src/session_store.rs`) writes one JSON `SessionRecord` per Session at `<config dir>/sessions/<project key>/<id>.json`; a child lives at `<root id>/children/<id>.json` (`session_path`, `child_session_path`). `SessionFormat::V5` is the marker `miso-session-v5`; V4 records are still read and rewritten as v5 on their next save; any other marker is `SessionStoreError::UnsupportedFormat` and is skipped, never rewritten. A `SessionStore` handle carries its Project and Session Origin.
- Parse once: `RawSessionRecord` becomes `SessionRecord` through `TryFrom`, which runs `Session::try_from(RawSession)`. Production reads report rule violations as typed `SessionStoreError`s.
- Writes are a temp file plus rename; only a record's first write fsyncs. Directories `0700`, files `0600` (ADR-0002).
- `LiveSession` owns the writer: `StartupSessionMode::{New, Continue, Resume(Uuid)}` selects `latest()` or `read()`, and `validate_startup` resolves the Session once into a `StartupTarget` (origin, Model ID, id) and `start` loads it by id; `startup::resolve_startup` composes store, target and Project Context so their origins agree; `saver.rs` coalesces writes. CLI: `--continue` and `--resume <id>` in `src/cli.rs`. Project identity (`ProjectKey`, branch, workspace root) is `src/project.rs`.
- Changing the persisted shape: edit `RawSession` and its conversion, add a fixture under `src/session_store/fixtures/`, extend `src/session_store/golden_tests.rs`, and bump `SessionFormat` for a breaking change (commit `3570864` did this for shell rules, v3). A breaking change also needs a `feat!` or `refactor!` commit (ADR-0006).

## Config

- `config_path()` is `$XDG_CONFIG_HOME/miso/miso.toml`, else `~/.config/miso/miso.toml`; logs go to `log_path()` in the state dir. `Config::load_from` parses `RawConfig` into `Config` (`src/config.rs`, tests `src/config/tests.rs`). Unknown or removed keys are errors with a message (`removed_config_key_error`). Environment overrides: `MISO_PROVIDER`, `MISO_MODEL`, `MISO_THEME`, `MISO_LOG_LEVEL`, `MISO_REASONING_EFFORT`.
- Sections: `[permissions]` (`shell`, `read_roots`), `[agents]` (`max_concurrent`), `[tools.limits]` (`ToolLimits`). A new key needs a field on `RawConfig`, a default, validation in `TryFrom`, a test, and a line in `docs/usage.md`.
- Themes: `src/ui/theme.rs` (`default_theme`, `catppuccin_theme`, `dracula_theme`, `gruvbox_theme`, `solarized_theme`); the set is documented in `AGENTS.md` and `docs/usage.md`. `/theme` previews one for the run.
- Modes: built-in `code` and `plan` prompts are `src/prompts/code.md` and `plan.md` (`src/prompt.rs`, `PromptModeRegistry`); extra Modes are Markdown at `<config dir>/prompts/<mode-id>.md`, loaded by `Config::load_prompt_mode_registry`.

## Instructions, skills and agents

- Instruction files: `INSTRUCTION_FILENAMES` is `AGENTS.md`; `discover_global_instruction_files` and `discover_project_instruction_files` (`src/instructions.rs`) build the `InstructionSet` rendered into System Context.
- Skills: `SkillCatalog::discover` (`src/skills.rs`) reads `~/.agents/skills` and each `.agents/skills` from the git root down to the launch directory. Invalid ones are `SkillDiagnostic`s, not fatal. The `skill` tool is `src/tool/skill.rs`; `/skill:name` forces a Skill over a same-name built-in.
- Agent definitions: see `agent.md`.

## Slash commands

- Built-ins are a static table in `src/command/registry.rs` (`BUILTIN_COMMANDS`, `SlashCommandId`); `recognize`, `lookup_skill` and `skill_command_name` resolve input; `parser.rs` splits it.
- The UI sends raw text; the Agent resolves it in `src/agent/command/submission.rs` (`builtin_for` maps `SlashCommandId` to `Builtin`) and handles it in `handle_submission`. Picker data is built in `src/ui/realm/slash/catalog.rs`.
- Add a built-in: add the `SlashCommandId` and table row, map it in `builtin_for`, add a `Builtin` or `UiPicker` variant in `src/agent/protocol.rs` if it needs UI, handle it in the UI, and extend `registry_contains_all_v1_builtins` and `every_builtin_and_alias_maps_to_its_command`. Mention it in `docs/usage.md`.
