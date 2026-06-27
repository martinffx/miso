# Agent Instruction Files

Status: approved

## Problem

Miso currently builds provider System Context from the active Mode Prompt only. Users who already maintain repository or global instruction files for coding agents, such as `AGENTS.md` and `CLAUDE.md`, need Miso to include those instructions automatically so they do not have to duplicate project guidance into every Mode Prompt.

The first version should support known instruction filenames rather than a fully configurable discovery system. The selected filenames are `AGENTS.md` and `CLAUDE.md`.

## Scope

**In scope:**

- Load known agent instruction files from the Miso config root and project-local locations.
- Include discovered instruction text in provider-facing System Context for future provider calls.
- Preserve the current Agent-owned Session model; instruction files are runtime context, not Session Turns.
- Keep provider request construction provider-agnostic through `PromptProjection`.
- Define deterministic ordering and canonicalization rules so repeated calls are stable.
- Document supported filenames and precedence in `README.md` and product context.

**Out of scope:**

- Implementing a fully configurable filename list in `miso.toml`.
- Hot-reloading instruction files while Miso is running.
- Persisting instruction file contents into Session records.
- UI for viewing or editing loaded instructions.
- Per-provider prompt behavior for instruction files.
- Automatic conflict resolution between contradictory instruction files.
- Loading tool-owned global files such as `~/.claude/CLAUDE.md`.
- Loading other compatibility files such as `GEMINI.md` or `.cursorrules`.

## User Stories

**US-1: Use project instructions automatically**

- As a user, I want Miso to read repository instruction files, so that provider calls follow project conventions without manual prompt setup.
- Given a project contains `AGENTS.md`, when I start Miso in that project and send a message, then the provider System Context includes that file's contents.
- Priority: must.

**US-2: Use global instructions automatically**

- As a user, I want Miso to read my global instruction files, so that my default agent preferences apply across projects.
- Given a global instruction file exists in the Miso config area, when I start Miso in any project, then the provider System Context includes the global instructions as a stable prefix component.
- Priority: must.

**US-3: Support common instruction filenames**

- As a user migrating from other coding-agent tools, I want Miso to understand `AGENTS.md` and `CLAUDE.md`, so that existing repo guidance works without renaming files.
- Given both filenames exist, when Miso builds System Context, then both files are included in deterministic order with clear delimiters.
- Priority: must.

## Constraints

- The Agent owns the canonical `Session`; instruction files must not become durable Session history.
- The UI renders `Session Projection`; it must not own provider System Context.
- Active Mode remains runtime state and still selects the base Prompt.
- Provider adapters should continue consuming one `PromptProjection`, not discover files independently.
- Stable System Context should remain byte-deterministic within a run for provider prefix caching.
- Instruction discovery must not let symlinks or relative paths escape intended global/project roots without an explicit design decision.
- Missing instruction files are normal and must not fail startup.
- Unreadable discovered instruction files need an explicit policy during design: fail startup, warn and skip, or surface deferred error.

## Context

### Prompt projection is the right integration seam

- `src/agent/projection.rs` defines `PromptProjection { system_context, turns }`.
- `prompt_projection_for_pending_call(mode, session)` currently builds `SystemContext::from_prompt_body(mode.prompt())` and pairs it with dynamic Session Turns.
- Providers receive the full `PromptProjection` via `Provider::stream(session_id, projection, settings)` in `src/provider/trait_def.rs`.

Implication:

- Instruction files should be incorporated before or during `PromptProjection` construction, so OpenAI and OpenRouter inherit the same behavior.
- Provider-specific modules should not read instruction files.

### System Context is already canonicalized

- `src/prompt.rs` has `canonicalize_prompt_body`, which normalizes CRLF/CR to LF, strips trailing whitespace-only lines, and ensures exactly one trailing newline.
- `PromptMode::new` canonicalizes configured and built-in Mode prompts.
- `SystemContext::from_prompt_body` canonicalizes again at projection time.

Implication:

- Instruction file bodies can reuse the same canonicalization rule.
- The design needs deterministic delimiters between Mode Prompt, global instructions, and local instructions; plain concatenation would make provenance and precedence harder to reason about.

### Config loading already has config-root file discovery patterns

- `src/config.rs` resolves the config file at `$XDG_CONFIG_HOME/miso/miso.toml`, falling back to `~/.config/miso/miso.toml`.
- Custom Modes are discovered from Markdown files directly under the config root's `prompts/` directory.
- Prompt discovery rejects a symlinked `prompts` directory and verifies prompt-file symlinks canonicalize inside the prompt directory.
- Startup loads Config and Prompt Mode Registry before constructing `MisoApp`.

Implication:

- Global instruction files can naturally live under the same config root as `miso.toml`, but the exact subpath needs design approval.
- Existing symlink-safety patterns can be reused for global instruction discovery.

### Project resolution already distinguishes project identity from current path

- `src/project.rs` resolves a `Project` from the current working directory.
- Git-backed `Project` identity is based on the Git common directory, so linked worktrees share one session namespace.
- The current `Project` type stores only key and branch; it does not retain repo root or current working directory.
- `MisoApp::new` separately records `current_working_directory` in UI startup metadata using `std::env::current_dir()`.

Implication:

- Local instruction discovery cannot use the current `Project` type as-is if it needs the Git repo root or ancestor walk.
- The design must decide whether "local" means current working directory only, nearest ancestor file, Git repository root, or both nearest and root files.

### Startup currently passes prompt modes into Agent runtime

- `src/main.rs` loads config and `PromptModeRegistry`, resolves provider/auth/project/session store, then creates `MisoApp`.
- `MisoApp::new` passes `PromptModeRegistry` and initial Mode id into `MisoAgent`.
- `agent_task_with_modes` stores the registry and active Mode id as runtime state.
- Each provider call looks up the active Mode and calls `prompt_projection_for_pending_call`.

Implication:

- Instruction-file state can follow the same runtime-only path as `PromptModeRegistry`.
- Because Mode changes happen at runtime, instruction files should either be independent from Mode or composed with whatever Mode is active when each provider call starts.

### Provider request construction preserves System Context as instructions

- `src/provider/responses_client.rs` maps `projection.system_context().rendered()` into the Responses `instructions` field.
- OpenAI Codex OAuth adds backend default instructions before System Context; public OpenAI and OpenRouter use System Context directly.
- Session Turns and reasoning continuity remain in `input`, after instructions.

Implication:

- Adding instruction files to `SystemContext` keeps them in the stable provider instructions bucket.
- The order inside System Context matters because the provider sees one composed instructions string.

### Current documentation already has repo-level instruction files

- The repository contains both `AGENTS.md` and `CLAUDE.md` at the workspace root.
- `README.md` currently documents Modes and custom prompt files, but not automatic instruction files.
- Product context defines `System Context` and `Prompt`, but does not yet name instruction files as a first-class runtime context source.

Implication:

- Documentation updates should introduce a term for loaded instruction files without confusing them with durable `Session` history or configured Mode Prompts.

## Research Questions To Resolve In Design

- Resolved: the first version includes exactly `AGENTS.md` and `CLAUDE.md`.
- Resolved: global Instruction Files live directly in the Miso config root, alongside `miso.toml`.
- Resolved: local discovery includes the nearest ancestor Instruction File(s) from the current working directory and the Git repository root Instruction File(s) when different.
- If both `AGENTS.md` and `CLAUDE.md` exist at the same scope, what is the precedence and delimiter format?
- Resolved: System Context composition order is active Mode Prompt, global Instruction Files, repository-root Instruction Files, then nearest local Instruction Files.
- Should unreadable files fail startup or be skipped with an Agent-visible warning?
- Should local instruction files be resolved once at startup, or re-read for each provider call in a later slice?
