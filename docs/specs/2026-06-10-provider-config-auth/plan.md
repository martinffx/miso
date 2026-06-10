# Implementation Plan: Provider Config And Auth

## Goal

Add file-backed provider configuration, separate auth storage, fail-fast startup validation, and minimal `clap` auth commands for `openai` and `openrouter` without building model selection UI.

## Phase 1: Config Schema And Startup Resolution

### T1: Reshape config into file-backed runtime settings
**Inputs:**
- Approved design at `docs/specs/2026-06-10-provider-config-auth/design.md`
- Current `src/config.rs`
- Existing startup flow in `src/main.rs`

**Description:**
Replace the current flat config shape with a file-backed runtime config that can represent the active provider, active model, and per-provider non-secret auth preference. Keep UI settings in the same file. The loader should ensure the config file exists by creating it with default contents when missing, then read and parse it. Remove any silent runtime fallback that bypasses the file.

**Files:**
- Modify: `src/config.rs`
- Modify: `src/main.rs`

**Validation:**
- Missing config file causes default config contents to be written, then loaded
- Parsed config includes top-level `provider`, `model`, `theme`, and `log_level`
- Parsed config includes provider sections for `openai` and `openrouter`
- No in-memory-only default path remains for normal startup

### T2: Add env-over-file config overlay and startup validation
**Inputs:**
- T1 config shape
- Design sections `Constraints`, `Config Resolution`, and `Error Handling`

**Description:**
Implement runtime env overlay for scalar active settings only: `MISO_PROVIDER`, `MISO_MODEL`, `MISO_THEME`, `MISO_LOG_LEVEL`, and `MISO_REASONING_EFFORT`. Add validation for unsupported provider values and empty model values before provider construction. Ensure errors are fail-fast and actionable.

**Files:**
- Modify: `src/config.rs`
- Modify: `src/main.rs`

**Validation:**
- Env values override file values for supported scalar settings
- Unsupported provider values return startup errors that name supported providers
- Empty model values return startup errors before any provider call
- Tests cover env precedence and validation failures

## Phase 2: Auth Store And Credential Resolution

### T3: Create auth store module and record types
**Inputs:**
- Approved auth store path and JSON shape from design
- Existing config and startup code

**Description:**
Create a dedicated auth module for reading and writing `~/.local/share/miso/auth.json`. Define typed auth records for OpenAI OAuth and OpenRouter API key storage. Keep this module focused on storage, decoding, permissions, and provider-keyed lookup.

**Files:**
- Create: `src/auth.rs`
- Modify: `src/lib.rs`
- Modify: `Cargo.toml`

**Validation:**
- Auth store decodes valid OAuth and API-key records
- Missing auth store reads as empty state, not malformed success
- Invalid auth store JSON returns a clear parse error
- Write path uses `0600` permissions

### T4: Resolve credentials with env-over-auth-store precedence
**Inputs:**
- T3 auth module
- Design section `Auth Resolution`
- Provider env names: `OPENAI_API_KEY`, `OPENROUTER_API_KEY`

**Description:**
Implement credential resolution helpers for the active provider. `OPENAI_API_KEY` and `OPENROUTER_API_KEY` must override stored auth records. For v1, OpenAI API key is env-only, OpenAI OAuth comes from auth store, and OpenRouter API key may come from env or auth store. Missing usable credentials must fail fast with provider-specific instructions.

**Files:**
- Modify: `src/auth.rs`
- Modify: `src/main.rs`

**Validation:**
- `OPENAI_API_KEY` wins over stored OpenAI OAuth preference
- `OPENROUTER_API_KEY` wins over stored OpenRouter API key
- Missing OpenAI credentials instruct users to run `miso auth openai` or set `OPENAI_API_KEY`
- Missing OpenRouter credentials instruct users to run `miso auth openrouter` or set `OPENROUTER_API_KEY`

## Phase 3: Provider Factory And Provider-Specific Behavior

### T5: Introduce provider factory for active provider construction
**Inputs:**
- Existing `src/provider/openai.rs` implementation
- Existing provider trait and provider event types
- T1 and T4 runtime config and credential resolution

**Description:**
Create a provider construction seam that selects the active provider from config rather than hard-coding OpenAI in `main.rs`. Keep the external `Provider` trait shape intact so the agent loop does not need to change. The factory should take resolved runtime config plus resolved credentials and return the chosen provider implementation or a startup error.

**Files:**
- Create: `src/provider/factory.rs`
- Modify: `src/provider/mod.rs`
- Modify: `src/main.rs`

**Validation:**
- Startup constructs OpenAI when `provider = "openai"`
- Startup constructs OpenRouter when `provider = "openrouter"`
- Factory errors are surfaced before the TUI starts
- Existing agent loop integration still compiles against the same provider trait

### T6: Update OpenAI provider for model normalization and explicit credential validation
**Inputs:**
- Existing `src/provider/openai.rs`
- Design section `Provider Behavior`
- T5 provider factory inputs

**Description:**
Refactor the OpenAI provider constructor so it no longer relies on the old flat config. Add explicit credential validation during construction and normalize only the `openai/` prefix for OpenAI model IDs before requests are built. Keep endpoint validation strict and fail on invalid HTTPS configuration.

**Files:**
- Modify: `src/provider/openai.rs`
- Modify: related tests in `src/provider/openai.rs`

**Validation:**
- Empty OpenAI credentials fail during provider construction
- `openai/gpt-5.5` becomes `gpt-5.5` only for the OpenAI provider
- Non-prefixed OpenAI model IDs pass through unchanged
- Invalid endpoint and non-HTTPS endpoint tests still pass

### T7: Add OpenRouter provider using the OpenAI-compatible transport
**Inputs:**
- Existing OpenAI-compatible request building logic
- Design section `Provider Behavior`
- T5 provider factory seam

**Description:**
Add an OpenRouter provider implementation that reuses the OpenAI-compatible transport shape but uses the OpenRouter base URL and leaves model IDs unchanged. Include any non-secret request headers chosen by the design. Keep this implementation independent from OpenAI-specific model normalization.

**Files:**
- Create: `src/provider/openrouter.rs`
- Modify: `src/provider/mod.rs`
- Modify: `src/provider/factory.rs`

**Validation:**
- OpenRouter provider targets `https://openrouter.ai/api/v1`
- Model IDs like `moonshotai/kimi-k2.6` and `openai/gpt-5.5` pass through unchanged
- OpenRouter provider fails on missing credentials before the first request
- Tests verify OpenRouter-specific request construction behavior

## Phase 4: Auth Commands And CLI Entry Point

### T8: Add `clap` CLI parsing for run and auth commands
**Inputs:**
- Approved CLI shape from design
- Current `src/main.rs`
- Existing dependencies in `Cargo.toml`

**Description:**
Introduce a small CLI surface with `miso`, `miso auth openai`, and `miso auth openrouter`. Keep parsing and command dispatch separate from startup config logic so normal app startup remains simple. No model-selection or config-management commands are needed in this phase.

**Files:**
- Modify: `Cargo.toml`
- Create: `src/cli.rs`
- Modify: `src/main.rs`
- Modify: `src/lib.rs`

**Validation:**
- `miso` still runs normal startup
- `miso auth openai` dispatches to auth flow instead of TUI startup
- `miso auth openrouter` dispatches to API-key storage flow instead of TUI startup
- CLI argument parsing tests cover supported subcommands

### T9: Implement `miso auth openrouter` storage flow
**Inputs:**
- T3 auth store module
- T8 CLI dispatch
- Design section `API Design`

**Description:**
Implement the OpenRouter auth command. Support both interactive prompt mode and `--api-key` flag mode. The command should store the API key in the auth store without logging secrets and exit cleanly without starting the TUI.

**Files:**
- Modify: `src/cli.rs`
- Modify: `src/auth.rs`

**Validation:**
- `miso auth openrouter --api-key ...` writes the expected auth record
- Interactive path stores the same record shape
- Auth store file is created with `0600`
- No secret values appear in logs or error messages

### T10: Implement `miso auth openai` browser OAuth flow
**Inputs:**
- OpenCode reference flow for browser OAuth
- T3 auth store module
- T8 CLI dispatch
- Design section `Provider Behavior`

**Description:**
Implement browser-based OpenAI OAuth as an explicit auth command that stores an OAuth auth record. Match the approved v1 scope: browser flow only, no headless or device flow. Keep the OAuth implementation behind a narrow module boundary so startup only consumes stored credentials.

**Files:**
- Create: `src/auth/openai_oauth.rs`
- Modify: `src/cli.rs`
- Modify: `src/auth.rs`
- Modify: `src/lib.rs`

**Validation:**
- OAuth command starts the browser flow and stores a successful auth record
- Stored auth record includes access token, refresh token, expiry, and account ID when available
- Failed callback or malformed token exchange surfaces a clear auth error
- Normal startup never launches the OAuth flow automatically

## Phase 5: Startup Integration And Quality Gates

### T11: Wire startup end-to-end and preserve session settings behavior
**Inputs:**
- T1 through T10
- Existing `CallSettings` and agent startup in `src/main.rs`

**Description:**
Connect resolved config and provider selection into the existing startup path. Ensure the initial `CallSettings` still receive the active model and reasoning effort after env overlay. Confirm that TUI startup only happens after config, credential resolution, and provider construction succeed.

**Files:**
- Modify: `src/main.rs`
- Modify: any supporting module imports or exports required for the final wiring

**Validation:**
- Successful startup passes the resolved active model into `CallSettings`
- Fail-fast config and auth errors stop before TUI initialization
- Existing startup behavior for theme and tracing still works

### T12: Run full verification and close gaps
**Inputs:**
- All previous tasks
- Existing test suite

**Description:**
Run the relevant quality gates, fix any regressions, and ensure new tests cover the config, auth, provider, and CLI seams. This task is for stabilization only, not new feature scope.

**Files:**
- Modify: test files or implementation files only as needed to fix discovered regressions

**Validation:**
- `cargo test` passes
- `cargo check` passes
- New tests cover startup config creation, env precedence, auth storage, provider selection, and CLI auth commands
- No unrelated behavior regresses in the agent loop or TUI startup
