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
  - A `/provider` Modal listing every Provider Profile, with the current one marked and those lacking
    a Credential marked with a fix hint.
  - A chained model pick: choosing an available provider opens the Models Modal for that provider.
    The switch applies only when a model is picked. Esc at either step cancels the whole switch.
  - `Command::SetProvider`, a fallible, idle-only switch of the root Agent's provider and model
    together.
  - Persisting the chosen provider and model on the root Session, and restoring them on resume.
  - Tagging Reasoning Items with their provider so a switch never replays foreign encrypted
    reasoning.
  - The miso-4mp fix: clear the pending model selection when the Agent reports an error.
- **Out of scope** (file as follow-ups):
  - Writing `miso.toml`.
  - A `--provider` CLI flag.
  - The CLI reshape: `login`/`logout`/`login status`, `resume <id>`/`resume --last`, and a hard break
    of `auth`, `-c` and `-r`.
  - Showing the provider in the Status Bar.
  - Fetching model lists from providers; `models_for_provider` stays static.

## User Stories

- **US-1 (must).** As a user who has just logged in to OpenRouter, I want to switch the Session to it
  from the TUI, so I need not edit config and restart.
  - Given OpenRouter has a Credential, when I run `/provider`, pick `openrouter`, then pick
    `moonshotai/kimi-k3`, then my next message goes to OpenRouter with that model and the Status Bar
    shows `moonshotai/kimi-k3`.
  - Given either picker is open, when I press Esc, then provider and model are unchanged and no
    command is sent.
- **US-2 (must).** As a user, I want to see which providers are usable and why not.
  - Given `OPENAI_API_KEY` is unset, when I open `/provider`, then `openai_api_key` is marked with
    `set OPENAI_API_KEY`. The hints for the other two are `run miso auth openai` and
    `run miso auth openrouter`.
  - Given I pick a marked provider, then an error is shown, no command is sent and the current
    provider is kept.
  - Given a Credential exists but resolution fails at switch time (for example an OAuth refresh
    fails), then an error is shown and provider, model and Status Bar are unchanged.
- **US-3 (must).** Given a turn is running, when I submit `/provider`, then it is refused with
  `finish or stop the current turn first` and no Modal opens.
- **US-4 (must).** As a user, I want a resumed Session to keep the provider and model I chose.
  - Given I switched a Session to `openrouter`/`moonshotai/kimi-k3` and quit, when I run
    `miso --resume <id>` or `miso --continue`, then it reopens on that provider and model, and the
    banner and Status Bar show them.
  - Given a record saved before this change, or a fresh `miso`, then `miso.toml` decides, as today.
  - Given `/clear`, then the current provider and model are kept, as the model is today.
  - Given the stored provider's Credential no longer resolves, then startup fails with an error naming
    the provider and the fix, as it does today when the configured provider lacks a Credential.
- **US-5 (should).** Subagents launched after a switch use the new provider unless their agent
  definition sets its own `provider`.
- **US-6 (should).** After a switch, `/model` lists the active provider's models.

## Constraints

- ADR-0008: the UI never imports `crate::provider`. The Agent decides Credential availability and
  sends it to the UI inside `UiPicker`.
- ADR-0010: provider calls are stateless, so a Session survives a provider switch. Provider-native
  continuity such as encrypted reasoning does not carry across.
- ADR-0003: parse at the boundary, make impossible states impossible, test at the edges. The pending
  provider lives in the picker's type, not in a loose field.
- Miso never rewrites `miso.toml`.
- Session format stays `miso-session-v4`; changes are additive and old records load unchanged.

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
  (`loop_task.rs:788`) includes the model but not the provider.
- **`SetModel`** (`protocol.rs:91`, `apply_set_model` at `loop_task.rs:1746`) is infallible and
  changes only `mode.settings.model` and the Session model.
- **The Session does not persist its model.** `Session.settings` is `#[serde(skip)]`
  (`src/agent/types/mod.rs:98`), and `MisoAgent::new` overwrites it from config on every start
  (`src/app.rs:232`). `SessionKind::Root` already carries a root-only `shell` field with
  `serde(default)` (`src/agent/types/delegation.rs:47`), the pattern to follow.
- **Startup order.** `main` builds the provider (`main.rs:278`) before the record is read
  (`app.rs:229`).
- **Credential checks.** `resolve_credentials_for_provider` (`src/auth.rs:376`) is synchronous and
  does no network I/O. Only `resolve_credentials_for_startup` may refresh OAuth tokens.
- **UI.** `/model` opens `PickerKind::Models` via `model_catalog(provider_profile, ...)`
  (`src/ui/realm/model.rs:2327`, `slash/catalog.rs:55`). `provider_profile` is static, set once from
  config (`src/app.rs:68`). `picker_select` sends `SetModel` and records `pending_model`
  (`model.rs:2711`), which is cleared only when a snapshot matches (`model.rs:1077`); a rejected
  switch therefore stays displayed (miso-4mp). No picker opens another today.
- **Reasoning.** `ReasoningItem` carries `encrypted_content` (`assistant_turn.rs:147`), projected by
  `src/agent/projection.rs:291`. That content is provider-specific.
- **Terminology.** The glossary already defines Provider Profile (`src/provider/CONTEXT.md`), Model
  Picker and Modal (`src/ui/CONTEXT.md`). This spec proposes **Provider Picker**: the Modal that
  lists Provider Profiles and starts a switch. `CONTEXT.md` is updated during implementation, not by
  this spec.

### Research

| Concern | Existing solution | Decision | Current requirement |
|---|---|---|---|
| Provider list | `ProviderKind`, `SUPPORTED_PROVIDERS` (`config.rs:19,181`) | modify (add `ProviderKind::ALL`) | List providers in `/provider` (US-1) |
| Local Credential check | `resolve_credentials_for_provider` (`auth.rs:376`) | reuse | Mark missing Credentials (US-2) |
| Build provider at runtime | `ProviderPool::get` (`factory.rs:55`) | reuse | Switch resolves provider (US-1) |
| Root provider call | Fixed generic `provider: P` (`loop_task.rs:257,2173`) | modify | Next call uses new provider (US-1) |
| Subagent provider inheritance | `RootSubagents.provider`; generation key omits provider | modify | Children follow the switch (US-5) |
| Switch command | `SetModel` (`protocol.rs:91`), infallible | new (`SetProvider`) | Atomic, fallible switch (US-1, US-2) |
| Session persistence | `Session.settings` is `serde(skip)`; resume overwrites it | modify | Restore on resume (US-4) |
| Startup ordering | Provider built before record read | modify | Resumed provider used from first call (US-4) |
| `/provider` routing | Command registry, `UiPicker` | new (`UiPicker::Providers`) | Show availability without a UI provider import (US-2) |
| Picker chain | `ActivePicker`, `PickerKind`; no chaining | new (`switch_to` in picker state) | Esc cancels the whole switch (US-1) |
| Provider shown in UI | Static `provider_profile` | modify (read from snapshot) | `/model` follows switch (US-6) |
| Rejected switch display | `pending_model` cleared only on match (miso-4mp) | modify | Failed switch not shown (US-2) |
| Reasoning replay | `ReasoningItem.encrypted_content` | modify (tag with provider) | Foreign reasoning not replayed (ADR-0010) |
| Docs and glossary | `docs/usage.md` command table, `src/agent/CONTEXT.md`, `src/ui/CONTEXT.md` | modify | Document `/provider` |

## Architecture

**Approach.** Resolve on switch. `SetProvider` resolves the provider through the pool at pick time.
Success swaps the root's provider and model; failure reports an error and changes nothing. The
switch is accepted only while the Agent is idle.

**Domain model**

- `ModelSelection { provider: ProviderKind, model: String }`: the pair a user chooses; it is what is
  switched, persisted and shown.
- `ProviderKind::ALL`: the canonical list for `/provider`.
- `CredentialStatus { Available, Missing { hint } }`, produced by a pure
  `auth::credential_status(kind, store, env)` wrapping `resolve_credentials_for_provider`. No network
  call, no OAuth refresh, no expiry check.

**Session (`src/agent/types`)**

- `SessionKind::Root` gains `selection: Option<ModelSelection>` (`serde(default)`, omitted when
  `None`). Delegated sessions do not carry it.
- Snapshots carry the selection to the UI, replacing the static `provider_profile` for `/model`.
- `ReasoningItem` gains `provider: Option<ProviderKind>`. The prompt projection omits Reasoning Items
  whose provider differs from the active one. `None` marks an item from before this change and is
  replayed as today.

**Agent (`src/agent/loop_task`): business logic and IO**

- The root loop replaces its fixed `provider: P` with `current: Arc<P>` and a `ProviderSource` seam
  offering `get(kind)` and `availability()`. `ProviderPool` implements it in production; tests use a
  fake. This seam is where provider IO varies, and it is the test surface for the loop.
- Submitting `/provider` is refused mid-turn. Otherwise the Agent replies with
  `UiPicker::Providers(entries)`.
- `Command::SetProvider(ModelSelection)` is accepted only when idle. It calls `source.get(kind)`. On
  success it swaps `current`, `settings.model`, the Session selection and `RootSubagents.provider`
  (and includes the provider in the launch generation key), persists, and sends a snapshot. On
  failure it sends an error and changes nothing.

**Startup (`src/main.rs`): the external seam**

- On resume, the record's selection is read before `resolve_startup_state` and overlaid on `Config`.
  The existing Credential resolution then runs unchanged, so an unresolvable stored provider fails
  with the same error as an unresolvable configured one.

**UI (`src/ui/realm`): no provider imports**

- Adds `PickerKind::Providers`. Picking a `Missing` entry shows the hint as an error and sends
  nothing. Picking an `Available` entry opens the Models picker with `switch_to: ProviderKind` in its
  state; Esc drops it with the picker.
- Picking a model sends `SetProvider` when `switch_to` is set and `SetModel` otherwise.
- `/model` and the Status Bar read the provider from the snapshot. The pending selection is cleared
  on `Error` (miso-4mp).

**Tested through**

| Area | Seam |
|---|---|
| Agent loop | Fake `ProviderSource` via the `Command`/`AgentEvent` interface: switch succeeds, switch fails, refused mid-turn, children inherit, foreign reasoning omitted |
| Session store | Golden fixtures: existing ones byte-identical, plus one with a selection and a tagged Reasoning Item |
| UI | Drive `/provider` and each pick with `UiMsg`; assert the `Command`s sent, `status_text`, and that Esc sends nothing |
| Auth | `credential_status` with injected env and store |

## API Design

In-process protocol (`src/agent/protocol.rs`); there is no network API.

```rust
Command::SetProvider(ModelSelection)        // UI -> Agent; accepted only when idle
UiPicker::Providers(Vec<ProviderEntry>)     // Agent -> UI, in reply to /provider

struct ModelSelection { provider: ProviderKind, model: String }
struct ProviderEntry  { provider: ProviderKind, status: CredentialStatus, current: bool }
enum CredentialStatus { Available, Missing { hint: &'static str } }
// hints: "set OPENAI_API_KEY" | "run miso auth openai" | "run miso auth openrouter"
```

Errors reach the Activity line through the existing error paths.

| Case | Message |
|---|---|
| `/provider` during a turn (refused at submission) | `finish or stop the current turn first` |
| Picking a `Missing` provider (UI side, nothing sent) | `{provider} has no credential: {hint}` |
| `SetProvider` resolution fails | `could not switch to {provider}: credentials unavailable` (details logged) |
| `SetProvider` arrives mid-turn (defensive) | `finish or stop the current turn first` |

## Data Model

The format stays `miso-session-v4`. Both additions are optional and omitted when absent. `Session`
and `ReasoningItem` do not use `deny_unknown_fields`, so older binaries ignore them.

```json
"kind": { "Root": { "selection": { "provider": "openrouter", "model": "moonshotai/kimi-k3" } } }
```

`ReasoningItem` gains `"provider": "openai_oauth"`; absent means an item from before this change.

No migration. Existing golden fixtures must load and round-trip unchanged; one new fixture covers a
selection and a tagged Reasoning Item. No config or CLI changes.

## Trade-offs

- **Resolve per call instead.** `CallSettings` would gain a provider and each call would use the pool.
  The command is simpler and works mid-turn, but a broken Credential only fails on the next message,
  after the switch has already happened.
- **Respawn the Agent.** Reuses the startup path but is heavy, must coordinate child agents, and
  conflicts with the Agent owning the Session (ADR-0008).
- **Write `miso.toml`.** Rejected: it reverses the no-rewrite rule. The choice lives with the Session.
- **One combined `/model` list across providers.** Rejected in favour of `/provider` then `/model`.
- **Why this approach wins.** The switch fails at the moment of choice, visibly, and leaves state
  untouched. Silent "nothing changed" is the failure that prompted this work.
- **Known limitations.**
  - Reasoning continuity does not cross providers; messages and tool results replay, and switching
    back restores the earlier provider's reasoning.
  - Untagged Reasoning Items from sessions saved before this change replay to a new provider and may
    be rejected. This affects only a resumed old session that is then switched; `/clear` or switching
    back avoids it.
  - An OAuth switch may take seconds if a token refresh happens. It cannot stall a stream because
    switching is idle-only.
  - Model lists stay static.

## Open Questions

None blocking. Follow-ups to file:

1. CLI reshape: `login`, `logout`, `login status`, `resume <id>`, `resume --last`, and a hard break
   of `auth`, `-c` and `-r`.
2. A `--provider` flag.
3. Showing the provider in the Status Bar.
