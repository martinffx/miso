# Provider Switching

## Problem

- After `miso auth openrouter` there is no way to use OpenRouter from inside Miso. The Provider
  Profile comes from `miso.toml` or `MISO_PROVIDER` at startup, and nothing changes it afterwards.
  Login stores a Credential but never selects the Provider, and Miso never rewrites `miso.toml`.
- `/model` lists models only for the startup Provider Profile, and `SetModel` changes only the model
  name, so it cannot move a Session to another Provider.
- Users today edit `miso.toml` or set an environment variable and restart. A Session also does not
  record which model it used: resume always takes the model from config.

## Scope

- **In scope:**
  - A **Model ID**: one `provider/model` string, for example `openrouter/moonshotai/kimi-k3`. The
    first segment names the Provider and the rest is the model. It is parsed once at every boundary.
  - Two providers, `openai` and `openrouter`. `openai` uses the ChatGPT login when present and
    falls back to `OPENAI_API_KEY`. `openai_oauth` and `openai_api_key` stay as parse aliases.
  - `miso.toml`, `MISO_PROVIDER`/`MISO_MODEL` and agent definitions accept the combined Model ID and
    the legacy `provider` plus bare `model`.
  - A `/provider` Modal listing every Provider, with the current one marked and those lacking a
    Credential marked with a fix hint.
  - A chained model pick: choosing an available provider opens the Model Picker filtered to that
    provider. The switch applies only when a model is picked. Esc at either step cancels the chain.
  - A cross-provider `SetModel(ModelId)`: fallible and idle-only. A same-provider `SetModel` behaves
    as today.
  - Persisting the Model ID on every root Session, including after a plain `/model`, and restoring
    it on resume.
  - The Status Bar shows the full Model ID.
  - Tagging Reasoning Items with their provider so a switch never replays foreign encrypted
    reasoning.
  - The miso-4mp fix: clear the pending model when the Agent reports an error.
- **Out of scope** (file as follow-ups):
  - Writing `miso.toml`.
  - A `--provider` or `--model provider/model` CLI flag.
  - The CLI reshape: `login`/`logout`/`login status`, `resume <id>`/`resume --last`, and a hard break
    of `auth`, `-c` and `-r`.
  - Additional providers such as Bedrock.
  - Fetching model lists from providers; `models_for_provider` stays static.

## User Stories

- **US-1 (must).** As a user who has just logged in to OpenRouter, I want to switch the Session to it
  from the TUI, so I need not edit config and restart.
  - Given OpenRouter has a Credential, when I run `/provider`, pick `openrouter`, then pick
    `moonshotai/kimi-k3`, then my next message goes to OpenRouter with that model and the Status Bar
    shows `openrouter/moonshotai/kimi-k3`.
  - Given either picker is open, when I press Esc, then the Model ID is unchanged and no command is
    sent.
- **US-2 (must).** As a user, I want to see which providers are usable and why not.
  - Given neither a ChatGPT login nor `OPENAI_API_KEY` exists, when I open `/provider`, then `openai`
    is marked with `run miso auth openai or set OPENAI_API_KEY`. The hint for `openrouter` is
    `run miso auth openrouter or set OPENROUTER_API_KEY`.
  - Given I pick a marked provider, then an error is shown, no command is sent and the current Model
    ID is kept.
  - Given a Credential exists but resolution fails at switch time (for example an OAuth refresh
    fails), then an error is shown and the Model ID, Session and Status Bar are unchanged.
- **US-3 (must).** Given a turn is active, when I submit `/provider`, then it is refused with
  `finish or stop the current turn first` and no Modal opens. A turn is active while streaming, at
  startup, waiting on an approval or a question, running tools, or resolving file references.
  Background subagents running while the root is idle do not block a switch.
- **US-4 (must).** As a user, I want a resumed Session to keep the Model ID I chose.
  - Given I switched a Session to `openrouter/moonshotai/kimi-k3`, or only picked a model with
    `/model`, and quit, when I run `miso --resume <id>` or `miso --continue`, then it reopens on that
    Model ID and the Status Bar shows it.
  - Given a record saved before this change, or a fresh `miso`, then `miso.toml` decides, as today.
  - Given `/clear`, then the current Model ID is kept.
  - Given the stored provider's Credential no longer resolves, then the Session still opens, with
    an error that names the fix, and `/provider` or `/model` can switch away or, after a login, back
    to it. A message sent meanwhile fails with that error and keeps its text. (Replaces: startup
    failed with an error naming the session's Model ID. The Daemon's own default provider with no
    Credential still stops it at start.)
- **US-5 (should).** Subagents launched after a switch use the new provider.
  - A definition that sets a Model ID uses it. A definition with a bare `model` inherits the parent's
    provider. A definition with `provider` but no `model` is still rejected.
- **US-6 (should).** After a switch, `/model` lists the active provider's models.
- **US-7 (must).** Given an existing `miso.toml`, env overrides or agent definitions in the legacy
  form, then they resolve to the same provider and model as before.

## Constraints

- ADR-0008: the UI never imports `crate::provider`. The Agent decides Credential availability and
  sends it to the UI inside `UiPicker`.
- ADR-0010: provider calls are stateless, so a Session survives a provider switch. Provider-native
  continuity such as encrypted reasoning does not carry across.
- ADR-0003: parse at the boundary, make impossible states impossible, test at the edges. The Model ID
  is parsed once into `ModelId`; the pending picker chain lives in the picker's type, not in a loose
  field.
- Miso never rewrites `miso.toml`.
- Session format stays `miso-session-v4`; changes are additive and old records load unchanged.
- Ctrl-C and `/quit` stay prompt while a switch is resolving.

## Context

- **Provider is fixed at startup.** `resolve_startup_state` (`src/main.rs:77`) builds the provider.
  `MisoAgent::spawn` (`src/app.rs:279`) wraps it in an `Arc`, seeds a `ProviderPool`, and passes the
  same `Arc` to the root loop as a generic `provider: P` (`src/agent/loop_task.rs:257`). The call is
  `provider.stream(...)` in `wait_for_stream_start` (`loop_task.rs:2173`). The root never consults
  the pool.
- **Subagents already switch provider.** An agent definition may set `provider` and `model`
  (`src/agent/definitions.rs:24`), and the child resolves it through `ProviderPool::get`
  (`src/agent/subagents.rs:127`, `src/provider/factory.rs:55`), which caches per provider, loads the
  AuthStore, resolves Credentials and times out after 45 seconds. `RootSubagents.provider`
  (`loop_task/root_subagents.rs:65`) is fixed, and the launch generation key
  (`loop_task.rs:462,788`) includes the model but not the provider.
- **`SetModel`** (`protocol.rs:91`, `apply_set_model` at `loop_task.rs:1746`) is infallible and
  changes only `mode.settings.model` and the Session model. It is handled in the startup, idle and
  stream phases (`loop_task.rs:2270,2543,2725`).
- **The Session does not persist its model.** `Session.settings` is `#[serde(skip)]`
  (`src/agent/types/mod.rs:98`), and `MisoAgent::new` overwrites it from config on every start
  (`src/app.rs:232`). `SessionKind::Root` already carries a root-only `shell` field with
  `serde(default)` (`src/agent/types/delegation.rs:47`), the pattern to follow.
- **Startup order.** `main` validates the session (`main.rs:252`), builds the provider
  (`main.rs:278`), and `SessionRuntime::start` reads the record again (`app.rs:229`).
- **Credential checks.** `resolve_credentials_for_provider` (`src/auth.rs:376`) is synchronous and
  does no network I/O. Only `resolve_credentials_for_startup` may refresh OAuth tokens.
- **Slash routing.** The Agent resolves all slash text (`resolve_submission`,
  `src/agent/command/submission.rs`) and relays pickers as `Builtin::OpenPicker(UiPicker)`.
  `handle_submission` (`loop_task.rs:1313`) is shared by the startup, idle and stream phases. The
  idle handler also runs while tools execute and approvals wait. No slash command is refused
  mid-turn today.
- **UI.** `/model` opens `PickerKind::Models` via `model_catalog(provider_profile, ...)`
  (`src/ui/realm/model.rs:2327`, `slash/catalog.rs:55`). `provider_profile` is static, set once from
  config (`src/app.rs:68`). `picker_select` sends `SetModel` and records `pending_model`
  (`model.rs:2711`), which is cleared only when a snapshot matches (`model.rs:1077`); a rejected
  switch therefore stays displayed (miso-4mp). `PickerKind` is a payload-free `Copy` discriminant;
  payload-carrying pickers live in `ActivePicker` (`model.rs:406`).
- **Reasoning.** `ReasoningItem` carries `encrypted_content` (`assistant_turn.rs:147`), projected by
  `src/agent/projection.rs:291`. That content is provider-specific. Only
  `complete_reasoning_item` (`types/mod.rs:982`) produces replayable items.
- **Terminology.** The glossary already defines Provider Profile (`src/provider/CONTEXT.md`), Model
  Picker and Modal (`src/ui/CONTEXT.md`). This spec adds **Model ID** and **Provider Picker**: the
  Modal that lists Providers and starts a switch. `CONTEXT.md` is updated during implementation, not
  by this spec.

### Research

| Concern | Existing solution | Decision | Current requirement |
|---|---|---|---|
| Provider list | `ProviderKind`, `SUPPORTED_PROVIDERS` (`config.rs:19,181`) | modify (collapse to `OpenAi`, `OpenRouter`; add `ALL`; old names become aliases) | List providers in `/provider` (US-1) |
| Model identity | `Config.model`, `CallSettings.model` as bare strings | new (`ModelId`) | One parsed provider-qualified model (US-1, US-4) |
| Config forms | `provider` + `model` in TOML, env, definitions | modify (accept both) | Old configs keep working (US-7) |
| OpenAI credentials | Two kinds, `openai_oauth` and `openai_api_key` | modify (OAuth, then API key) | One `openai` provider (US-2) |
| Local Credential check | `resolve_credentials_for_provider` (`auth.rs:376`) | reuse | Mark missing Credentials (US-2) |
| Build provider at runtime | `ProviderPool::get` (`factory.rs:55`) | reuse | Switch resolves provider (US-1) |
| Root provider call | Fixed generic `provider: P` (`loop_task.rs:257,2173`) | modify (`Option<ProviderSwitch<P>>` closures, `mut provider`) | Next call uses new provider (US-1) |
| Subagent provider inheritance | `RootSubagents.provider`; generation key omits provider | modify (delete the field; derive from the Model ID; key on `ModelId`) | Children follow the switch (US-5) |
| Switch command | `SetModel` (`protocol.rs:91`), infallible | modify (take `ModelId`; fallible across providers) | Atomic, fallible switch (US-1, US-2) |
| Session persistence | `Session.settings` is `serde(skip)`; resume overwrites it | modify (`SessionKind::Root.model`) | Restore on resume (US-4) |
| Startup ordering | Validate, build provider, then read the record again | modify (`SessionRuntime::start` first; pure overlay) | Resumed Model ID used from first call (US-4) |
| `/provider` routing | Command registry, `UiPicker` | new (`UiPicker::Providers`, `SubmissionOutcome::ChooseProvider`) | Show availability without a UI provider import (US-2) |
| Active-turn test | Per-phase state, no shared predicate | new (`TurnActivity` passed to `handle_submission`) | Refuse mid-turn (US-3) |
| Picker chain | `ActivePicker`, `PickerKind`; no chaining | new (`ActivePicker::ProviderSwitch`) | Esc cancels the whole chain (US-1) |
| Provider shown in UI | Static `provider_profile` | modify (read from snapshot settings) | `/model` follows switch (US-6) |
| Rejected switch display | `pending_model` cleared only on match (miso-4mp) | modify (clear on `Error`) | Failed switch not shown (US-2) |
| Reasoning replay | `ReasoningItem.encrypted_content` | modify (tag with provider) | Foreign reasoning not replayed (ADR-0010) |
| Docs and glossary | `docs/usage.md`, `README.md`, `CONTEXT.md` files | modify | Document `/provider` and Model IDs |

## Architecture

**Approach.** Resolve on switch. A cross-provider `SetModel` resolves the provider at pick time.
Success swaps the root's provider and Model ID; failure reports an error and changes nothing. The
switch is accepted only while the Agent is idle.

**Domain model**

- `ModelId { provider: ProviderKind, model: String }`: the single value that is switched, persisted
  and shown. It is stored and displayed as `provider/model`; the first segment is the provider. An
  unknown prefix or a bare string is a parse error. A legacy-pair constructor `(kind, model)` accepts
  an already-prefixed model: `openai` + `openai/gpt-6.1-sol` is `openai/gpt-6.1-sol`, while
  `openrouter` + `openai/gpt-5.5` is `openrouter/openai/gpt-5.5`.
- `ProviderKind { OpenAi, OpenRouter }` with `ALL`; `openai_oauth` and `openai_api_key` parse as
  `OpenAi`.
- `CredentialStatus { Available, Missing { hint } }`, produced by a pure
  `auth::credential_status(kind, store, env)` wrapping `resolve_credentials_for_provider`. No network
  call, no OAuth refresh, no expiry check.

**Session (`src/agent/types`)**

- `CallSettings.model` is a `ModelId`. Providers send the bare `model()`.
- `SessionKind::Root` gains `model: Option<ModelId>` (`serde(default)`, omitted when `None`). It is
  written from the settings whenever a root Session is persisted. Delegated sessions do not carry it.
- The snapshot already carries `settings()`, so the UI reads the provider from
  `settings().model.provider()` instead of the static `provider_profile`.
- `ReasoningItem` gains `provider: Option<ProviderKind>`, set in `complete_reasoning_item`. The prompt
  projection omits Completed Reasoning Items whose provider differs from the active one. `None` marks
  an item from before this change and is replayed as today.

**Agent (`src/agent/loop_task`): business logic and IO**

- `run_agent_loop` keeps `mut provider: P` and gains `Option<ProviderSwitch<P>>`: a resolve closure
  and a statuses closure. Production passes `ProviderPool::get` and `credential_status`; the legacy
  entry points and `child_task` pass `None`, so they answer "unavailable". This follows the closure
  seam of `SubagentCoordinator::start_with`.
- `RootSubagents.provider` is deleted. `LaunchContext.provider` comes from the Session's Model ID, and
  the launch generation key uses `ModelId` so a provider change invalidates it.
- `/provider` resolves to `SubmissionOutcome::ChooseProvider`. Each phase passes a `TurnActivity`:
  startup and stream always pass Running; idle computes it from the scheduler, materialization, the
  active assistant turn and the call phase. Running refuses with `finish or stop the current turn
  first`. Otherwise the Agent replies with `UiPicker::Providers(entries)`.
- `Command::SetModel(ModelId)`:
  - same provider: today's `apply_set_model`, in every phase;
  - different provider: refused in startup, stream and any active idle phase. When idle it resolves
    inside a `select!` over `command_rx` and `event_tx.closed()`, so Shutdown or Cancel aborts the
    switch and any other command is refused meanwhile. On success it clones the Session, persists
    (skipped for a Session with no turns and no record), then swaps the provider, mode settings and
    Session settings and sends a snapshot. On failure it sends an error and changes nothing.
- `/clear` keeps the Model ID through `mode.settings`.

**Startup (`src/main.rs`): the external seam**

- `main` calls `SessionRuntime::start` before `resolve_startup_state`, so the record is read once, and
  a pure `overlay_session_model(config, &session)` applies the stored Model ID to `Config`.
  `MisoAgent::new` takes the started `(SessionRuntime, Session)` and no longer overwrites settings.
  `validate_startup` is removed.
- Credential resolution then runs unchanged. A failure for a stored provider is prefixed with the
  session's Model ID.

**UI (`src/ui/realm`): no provider imports**

- `PickerKind::Providers` carries no payload. The chain lives in
  `ActivePicker::ProviderSwitch(ChooseProvider { state, entries } | ChooseModel { state, provider })`,
  so Esc drops the whole chain.
- Picking a `Missing` entry shows the hint as an error and sends nothing. Picking an `Available`
  entry lists `model_catalog(provider)`; picking a model sends `SetModel(ModelId)`.
- `/model` and the Status Bar read the Model ID from the snapshot. `pending_model` is an
  `Option<ModelId>`, set only for same-provider picks so the Status Bar does not move during a
  cross-provider resolve. It is cleared on a matching snapshot or on `Error` (miso-4mp).

**Tested through**

| Area | Seam |
|---|---|
| Model ID and config | Parse cases, both config forms, env overrides, definitions in both forms |
| Auth | `credential_status` and OpenAI fallback with injected env and store |
| Agent loop | Fake resolver via the `Command`/`AgentEvent` interface: switch succeeds, fails, refused in each active phase, Shutdown during a stuck resolve, children inherit, foreign reasoning omitted, `/clear` keeps the ID, empty-session switch does not shadow `--continue` |
| Session store | Golden fixtures: existing ones byte-identical, plus one with a Model ID and a tagged Reasoning Item |
| Startup | `overlay_session_model` cases, single record read, credential error names the Model ID |
| UI | Drive `/provider` and each pick with `UiMsg`; assert the `Command`s sent, `status_text` unchanged during a cross-provider send, and that Esc sends nothing |

## API Design

In-process protocol (`src/agent/protocol.rs`); there is no network API.

```rust
Command::SetModel(ModelId)                  // UI -> Agent; cross-provider only when idle
UiPicker::Providers(Vec<ProviderEntry>)     // Agent -> UI, in reply to /provider

struct ModelId        { provider: ProviderKind, model: String }  // "openrouter/moonshotai/kimi-k3"
struct ProviderEntry  { provider: ProviderKind, status: CredentialStatus, current: bool }
enum CredentialStatus { Available, Missing { hint: &'static str } }
// hints: "run miso auth openai or set OPENAI_API_KEY" | "run miso auth openrouter or set OPENROUTER_API_KEY"
```

`UiPicker`, `Builtin` and `AcceptedSubmission` lose `Copy`. Model ID grammar: `<provider>/<model>`,
where `<provider>` is `openai` or `openrouter` (or an alias) and `<model>` may itself contain `/`.
`bedrock/opus-5.5` is rejected until that provider exists.

Errors reach the Activity line through the existing error paths.

| Case | Message |
|---|---|
| `/provider` during a turn (refused at submission) | `finish or stop the current turn first` |
| `/provider` without a provider switch (legacy entry points) | `provider switching is unavailable` |
| Picking a `Missing` provider (UI side, nothing sent) | `{provider} has no credential: {hint}` |
| Cross-provider `SetModel` resolution fails | `could not switch to {provider}: credentials unavailable` (details logged) |
| Cross-provider `SetModel` arrives mid-turn (defensive) | `finish or stop the current turn first` |
| Stored provider's Credential is missing when its Session opens | The Session opens; `{provider} has no credential: {hint}; or switch provider with /provider` is shown, and is the failure of any call made meanwhile |

## Data Model

The format stays `miso-session-v4`. Both additions are optional and omitted when absent. `Session`
and `ReasoningItem` do not use `deny_unknown_fields`, so older binaries ignore them.

```json
"kind": { "Root": { "model": "openrouter/moonshotai/kimi-k3" } }
```

`ReasoningItem` gains `"provider": "openai"`; absent means an item from before this change.
`ProviderKind` serializes as `openai` or `openrouter`.

`miso.toml` accepts either form; the default config writer emits the combined form:

```toml
model = "openrouter/z-ai/glm-5.3-flash"      # combined
# provider = "openrouter"                      # legacy pair, still loads
# model = "z-ai/glm-5.3-flash"
```

No migration. Existing golden fixtures must load and round-trip unchanged; one new fixture covers a
Model ID and a tagged Reasoning Item. Config accepts the combined form; there are no CLI changes.

## Trade-offs

- **Resolve per call instead.** `CallSettings` would hold a provider and each call would use the pool.
  The command is simpler and works mid-turn, but a broken Credential only fails on the next message,
  after the switch has already happened.
- **Respawn the Agent.** Reuses the startup path but is heavy, must coordinate child agents, and
  conflicts with the Agent owning the Session (ADR-0008).
- **Write `miso.toml`.** Rejected: it reverses the no-rewrite rule. The choice lives with the Session.
- **One combined `/model` list across providers.** Rejected in favour of `/provider` then `/model`.
- **A separate provider and model pair.** Rejected: a definition could half-set it, and every
  boundary would re-pair the two. One parsed `ModelId` removes the invalid states.
- **One `openai` provider.** Merging the OAuth and API-key kinds hides the credential from the model
  ID. The cost is that an `openai_api_key` config now prefers the ChatGPT login when one exists. That
  can change billing and data-handling terms for a legacy user. Miso falls back to `OPENAI_API_KEY`
  when the login is unusable, documents the change in `docs/usage.md`, and has no logout command
  yet (follow-up).
- **Closures instead of a `ProviderSource` trait.** `Provider` uses RPITIT and `ProviderPool` returns
  a concrete `Arc`, so closures reuse the existing `start_with` seam and need no "fixed" impl.
- **Why this approach wins.** The switch fails at the moment of choice, visibly, and leaves state
  untouched. Silent "nothing changed" is the failure that prompted this work.
- **Known limitations.**
  - Reasoning continuity does not cross providers; messages and tool results replay, and switching
    back restores the earlier provider's reasoning.
  - Untagged Reasoning Items from sessions saved before this change replay to a new provider and may
    be rejected. This affects only a resumed old session that is then switched; `/clear` or switching
    back avoids it.
  - An OAuth switch may take seconds if a token refresh happens. It cannot block quit, because the
    resolve runs inside a `select!` that Shutdown and Cancel abort.
  - Running subagents keep the provider they launched with; only later launches use the new one.
  - Model lists stay static.
  - Reasoning tags are per provider, not per credential. If a Session moves from the ChatGPT login
    to `OPENAI_API_KEY` across a restart, its ChatGPT-backend encrypted reasoning replays to the
    platform API under the same `openai` tag.

## Deviations from Design

Recorded during implementation; where they differ, this section wins over the text above.

From the plan:

- Model ID (`provider/model`, parsed once into `ModelId`) replaces `ModelSelection`; the Provider Picker only filters the Model Picker.
- `ProviderKind` collapses to `OpenAi` and `OpenRouter`; `openai_oauth` and `openai_api_key` remain parse aliases; OpenAI resolves OAuth first and falls back to `OPENAI_API_KEY`.
- `miso.toml`, `MISO_PROVIDER`/`MISO_MODEL` and agent definitions accept both the combined Model ID and the legacy provider plus bare model.
- `Command::SetModel(ModelId)` replaces the planned `SetProvider`: same-provider is infallible and allowed mid-turn, cross-provider is idle-only and fallible.
- Every persisted root Session records its Model ID, including after a plain `/model`; `/clear` carries it forward.
- The Status Bar shows the full Model ID.
- The T1 file list widened to every call site of the collapsed `ProviderKind` (factory, auth, main, app, definitions, catalog) after the first implementer returned BLOCKED.
- File lists widened and dependencies fixed after a static audit: T3 and T4 depend on T2, T8 depends on T7; `PickerKind::Providers` moves from T9 to T7; `CallSettings::with_model` takes a `ModelId` and `Command::SetModel` stays a `String` until T8.

From implementation:

- (a) T8 tests live in `src/agent/loop_task/provider_switch_tests.rs`, not `tests/agent_loop/provider_switch.rs`.
- (b) `UiPicker::Providers` carries `ProviderEntry { provider: ProviderKind, status: CredentialStatus, current }`. The UI reuses `crate::auth::CredentialStatus` and does not import `crate::provider`.
- (c) Picking a Missing provider closes the Provider Picker and shows the error in the Activity Row.
- (d) An unusable ChatGPT login (invalid record, or expired and failing to refresh) falls back to
  `OPENAI_API_KEY` with a warning, so a legacy `openai_api_key` config keeps starting.
- (e) Exception to US-7: an agent definition whose `model` is a combined Model ID such as
  `openai/gpt-5.5` and has no `provider` pins that provider instead of inheriting the parent's.
  Add `provider: openrouter` to keep inheriting an OpenRouter slug.
- (f) While a switch resolves, child-scoped commands are routed to the child, root decisions and
  answers are rejected in their typed form, and `/quit` is accepted.
- (g) Merged with ADR-0011 (the Agent publishes a persistent Session; `AgentEvent` and `SessionRuntime`
  are gone). A switch is saved by the background saver like any other change, so there is no
  synchronous "persist, then swap" step and no persist-failure branch; a failed resolution still
  changes nothing. The Model ID lives in `SessionKind::Root.model`, which `Session::durable_eq`
  compares, so a model-only change is saved. A mid-stream `/model` pick therefore writes the record.
- (h) Startup keeps main's shape: `main` calls `LiveSession::validate_startup`, which also returns the
  stored Model ID, overlays it with `overlay_session_model`, builds the provider, and
  `MisoAgent::new` starts the Live Session. The record is read twice, not once.
- (i) The UI clears `pending_model` when a new Agent error is published (miso-4mp), tracked by the
  error's `Arc` pointer so a later frame carrying the same error does not clear a newer pick.

## Open Questions

None blocking. Follow-ups to file:

1. CLI reshape: `login`, `logout`, `login status`, `resume <id>`, `resume --last`, and a hard break
   of `auth`, `-c` and `-r`.
2. A `--provider` flag, or `--model provider/model`.
3. Additional providers such as Bedrock.
