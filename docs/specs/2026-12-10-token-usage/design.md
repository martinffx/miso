# Token Usage and Cost

## Problem

Users cannot see how many tokens a Session has used, what it has cost, or how
full the model's context window is. Miso parses no token usage today: the
Responses stream's terminal event carries `response.usage`, but
`ResponseStreamEvent::Completed {}` has no fields and serde drops it
(`src/provider/responses_client/events.rs:189`).

Every Miso user has this problem, on both Provider Profiles. Today they check
the OpenAI or OpenRouter dashboard after the fact.

This is Spec 2 of the Status Bar work. `docs/specs/2026-10-07-status-bar/design.md`
left a slot for a usage argument on `status_bar_line`.

## Scope

**In scope:**
- Per Provider Call: input, cached input and output tokens, and a cost that is
  Billed, Estimated or Unknown, recorded in the Session Log.
- Session totals, saved with the Session and published to Clients.
- Context fill: the last root Provider Call's prompt as a percentage of the
  model's input limit, or its tokens as a percentage of the context window when
  no input limit is known.
- Subagent usage and cost rolled into the Delegating Session's totals.
- A Model Catalog built from models.dev: a background fetch with a disk cache.
- A usage segment in the Status Bar.

**Out of scope:**
- Per-turn or per-call breakdowns in the UI.
- Budgets, limits, warnings and compaction.
- A `/cost` or `/usage` command.
- Cache-write tokens (OpenAI does not report them).
- models.dev pricing tiers (`tiers`, `context_over_200k`).
- A bundled catalog snapshot.
- Repricing calls whose cost was Unknown.

## User Stories

All stories are **must**.

### US-1: See Session usage in the Status Bar

As a user, I want input, cached and output token totals and the cost in the
Status Bar, so that I know what the Session has used.

- Given a Session with recorded calls, when idle or running, then the Status
  Bar shows `↑<input> ↓<output> ⟳<cached> $<cost>`, e.g.
  `↑12.3k ↓4.1k ⟳8.0k $0.42`.
- Given a Session with no recorded calls, then the usage segment is omitted.
- Given a call finishes, then the totals update on the next frame.
- Token counts read `999`, `1.2k` or `3.4M`. Cost shows 2 decimals; a non-zero
  cost under one cent shows `<$0.01`.

### US-2: See context fill

As a user, I want the context percentage, so that I know how full the
conversation is.

- Given the last root call used 148,000 tokens (input + output) and the model's
  `limit.context` is 400,000 with no `limit.input`, then the Status Bar shows
  `37%` after the cost.
- Given the model has a `limit.input` of 272,000 and the last root call's prompt
  was 136,000 input tokens, then the Status Bar shows `50%`, whatever the output.
- Given the model is not in the Model Catalog, then the percentage is omitted.
- Given a subagent call finishes, then the percentage does not change.

### US-3: Cost from the best source

As a user, I want the most accurate cost available.

- Given OpenRouter returns `usage.cost`, then the call's cost is that value,
  marked Billed.
- Given no billed cost and a catalog price, then the cost is
  `(input − cached) × input_price + cached × cache_read_price + output × output_price`,
  with prices in USD per 1M tokens, marked Estimated. Without a `cache_read`
  price, cached tokens use the input price.
- Given the ChatGPT OAuth backend, then the cost is estimated at API list price,
  like any other OpenAI call.
- Given no billed cost and no catalog price, then the call's cost is Unknown,
  and the Session total shows the known part with a `+` suffix, e.g. `$0.42+`.
  When no cost is known at all, the cost is omitted.

### US-4: Usage survives restart

- Given a Session with usage is reopened, or the daemon restarts, then its
  totals and context fill match what they were before.
- Given a Session saved before this feature, then it loads with zero usage and
  no usage segment.

### US-5: Subagents count

- Given a subagent used 5,000 input tokens and cost $0.10, when its result is
  imported, then the parent's totals include them.

### US-6: The catalog stays fresh without blocking

- Given no cache file, or one last modified more than 24 hours ago, then the
  Agent fetches `https://models.dev/api.json` in the background, checks it
  parses, and writes the cache atomically.
- Given the fetch fails, then a stale cache is used if present; otherwise there
  are no estimates and no percentage. The UI never blocks, and the failure is
  logged, not shown.
- Given the catalog has not loaded yet when a call finishes, then that call's
  cost is Unknown (unless Billed) and its context window is absent. Neither is
  revisited later.

## Constraints

- `ProviderEvent` and `Session` derive `Eq`, so cost is an integer
  (`MicroUsd`), never `f64`.
- The 1000-line file limit is hard. `src/agent/live_session.rs` (992),
  `src/agent/agent_loop.rs` (983) and `src/session_store/log.rs` (940) must not
  gain more than a couple of lines; new types go in new files.
- A new Session Event variant makes a Session Log, and a `Committed` update,
  unreadable by older builds (`SessionEvent` is a strict serde enum). Under
  ADR-0015 as amended (explicit upgrades) and agent-daemon decision T33 such a
  variant raises `MIN_SUPPORTED`. No daemon has been released (version
  `0.1.0`, feature `daemon` off by default), so no older peer exists: this
  change does not bump the version, and the first release that ships the
  daemon sets `MIN_SUPPORTED` to its own version, covering these events.
- The UI never imports Providers or the Model Catalog (ADR-0008). Usage reaches
  the UI only through the published Session.
- A Session changes only through Session Events folded by deciders (ADR-0011,
  ADR-0012).

## Context

### How other harnesses do it

| | Fields kept | Cost source | Prices from | Context % | Subagents |
|---|---|---|---|---|---|
| opencode | in, out, reasoning, cache read/write; per message plus session totals | provider-billed wins, else price × tokens | models.dev, 5-minute refresh, bundled snapshot | last call ÷ `limit.context` | own rows; summed for display |
| Crush | prompt, completion, cost on the session row | provider-billed wins, else price × tokens | own catalog, cached plus embedded | last step ÷ context window | cost rolled into parent |
| Codex | in, cached, cache write, out, reasoning; last and total | none | none | last call total ÷ 95% of window, minus a 12k baseline | own thread |
| pi | in, out, cache read/write, cost breakdown per message | price × tokens; OpenRouter billed cost overrides | catalog built from models.dev and OpenRouter | last call ÷ context window | tool usage kept separately |
| Claude Code | in, out, cache read/write | list price × tokens | built-in table | last call input ÷ window | counted in cost |

Common ground: usage is read from the stream's terminal event, never from
headers; a provider-billed cost wins over an estimate; context fill uses the
last call, not the running total.

### Wire shapes

- **OpenAI Responses:** `usage{input_tokens, input_tokens_details.cached_tokens, output_tokens, output_tokens_details.reasoning_tokens, total_tokens}`.
  `input_tokens` includes cached tokens; `output_tokens` includes reasoning. No cost.
- **OpenRouter Responses:** the same fields plus `cost` (billed, USD) and
  `cost_details`, always sent on `response.completed` / `response.incomplete`.
- **models.dev `api.json`:** provider id → `models` → model id →
  `{cost{input, output, cache_read, …}, limit{context, output, input?}}`.
  Prices are USD per 1M tokens. `openai` and `openrouter` are both present;
  OpenRouter model ids are `vendor/model`.

### What exists in Miso

| Concern | Existing solution | Decision | Current requirement |
|---|---|---|---|
| Reading usage from the stream | `Completed {}` and `ResponseOutcomePayload` drop `response.usage` (`responses_client/events.rs:189,222-258`) | modify | Read tokens and OpenRouter's `cost` |
| Usage reaching the Agent | `ProviderEvent::Done { stop_reason }` (`provider/types.rs:31`), built in 131 places | new variant `ProviderEvent::Usage` before `Done` | Carry usage without touching 131 sites |
| Backend differences | `ResponsesBackendPolicy` (`responses_client.rs:42`) | reuse, unchanged | OpenAI never sends `cost`, so read it leniently everywhere |
| Provider Call | Runtime `ProviderCall` (`agent_loop/provider_call.rs:144`); glossary term in `src/agent/CONTEXT.md` | reuse | The unit usage is recorded per |
| Recording on the Session | `SessionField::Todos`, `replace_todos` and its fold (`types/event.rs:76,565`; `types/session_deciders.rs:211`) | new field and events, same pattern | Save usage and publish it |
| Saving | Append-only Session Log; `RawSession` with `#[serde(default)]` (`types/durable.rs:18`) | modify | Old logs stay readable |
| Daemon to TUI | Clients fold `Committed` log lines (`ui/store/agent/remote.rs:517`) | reuse | Usage reaches the TUI with no protocol change |
| Subagents | Each is its own Session; `import_child_result` emits a `DelegatedResultTurn` (`types/session_deciders.rs:71`) | modify | Roll child totals into the parent |
| Model identity | `ModelId { provider, model }` (`config.rs:101`) | reuse | Key into models.dev |
| Price and context catalog | None; `models_for_provider` is a hard-coded id list (`config.rs:430`) | new | Estimates and context fill |
| HTTP | `reqwest 0.13` | reuse | Fetch `api.json` |
| Cache directory, atomic write | `dirs` crate; `tempfile::NamedTempFile::persist` (`config/edit.rs:44`) | reuse | Cache file |
| Status Bar | `status_bar_line(model, git, theme)` behind `Memo<StatusBarProps>` (`ui/views/footer.rs:43`, `ui/views/status_bar.rs:12`) | modify | Usage segment |
| Number formatting | None | new pure helpers in `footer.rs` | `12.3k`, `$0.42` |

## Architecture

### Flow

```
Provider stream ──parse──▶ ProviderEvent::Usage(ProviderUsage)   (before Done or Error)
        │
apply_event (provider_call.rs) ── ModelCatalog::lookup(call's ModelId)
        │  prices it into a CallUsage
        ▼
record_usage decider ──▶ SessionEvent::UsageRecorded(CallUsage)
        │                         │
  fold: Session.usage.record   Session Log line ──▶ daemon Committed ──▶ TUI fold
        ▼
published Session ──selector──▶ StatusBarProps.usage ──▶ status_bar_line
```

A child loop records into its own Session the same way. When the root imports
the child's result, `import_child_result` also emits
`SessionEvent::UsageAbsorbed(SessionUsage)` carrying the child's totals.

### Domain model (pure: `src/agent/types/usage.rs`)

- **`TokenCounts { input, cached, output }`** (`u64`). Wire meaning: `input`
  includes `cached`; `output` includes reasoning. Addition saturates.
- **`MicroUsd(u64)`**: a cost in millionths of a US dollar.
- **`CallCost`**: `Billed(MicroUsd) | Estimated(MicroUsd) | Unknown`.
- **`CallUsage { tokens, cost: CallCost, context: ContextFill }`**: one
  Provider Call. It is the `UsageRecorded` payload, so the Session Log keeps the
  per-call history.
- **`ContextFill { used: u64, window: Option<u64> }`**: with an input limit, the
  call's `input` against it; otherwise `input + output` against the model's
  context window, when it was recorded.
- **`SessionUsage { tokens, cost: MicroUsd, cost_incomplete: bool, last_call: Option<ContextFill> }`**:
  - `record(CallUsage)` adds tokens and any known cost, sets `cost_incomplete`
    when the cost is Unknown, and replaces `last_call`.
  - `absorb(SessionUsage)` adds tokens, cost and `cost_incomplete`, and leaves
    `last_call` unchanged, so subagents never move the context fill.
  - `context_percent() -> Option<u8>`: `used × 100 / window`, capped at 100.
  - `is_empty()`: no call recorded or absorbed; the Status Bar omits the segment.
`TokenCounts` and `MicroUsd` are defined in `src/provider/types.rs` (see
[Provider](#provider-srcprovider)) and derive serde unconditionally, because the
Session embeds them. `Price` lives in the Model Catalog, so the catalog never
imports Agent types.

### Model Catalog (`src/model_catalog.rs`, `src/model_catalog/fetch.rs`)

- **`Price { input, output, cache_read: Option }`**, in micro-USD per 1M tokens.
  `Price::estimate(TokenCounts) -> MicroUsd` applies the US-3 formula, with
  `cached` capped at `input`.
- **Pure core.** `Catalog::parse(&[u8]) -> Result<Catalog, _>` reads models.dev
  JSON, keeps only the `openai` and `openrouter` providers, and maps
  `(ProviderKind, model id)` to `ModelInfo { price: Option<Price>, context: Option<u64> }`.
  This is where untrusted catalog input is parsed. A bad entry yields
  `price: None` or `context: None`; only an unparseable document is an error.
- **IO edge.** `fetch::refresh(cache_path, now, fetcher)`:
  1. Read the cache; if it parses, publish it.
  2. If the cache is missing, unparseable or older than 24 hours by mtime,
     fetch `https://models.dev/api.json`, parse it, and write the raw bytes with
     a temp file in the same directory followed by `persist`. Publish the new
     catalog.
  3. On any failure, log it and keep whatever is published.
  The cache path is `$XDG_CACHE_HOME/miso/models-dev.json`, else
  `~/.cache/miso/models-dev.json`, from a testable `cache_dir_from` helper next
  to `state_dir_from` in `src/fs_private.rs`. The fetcher and clock are injected
  for tests.
- **Handle.** `ModelCatalog` is a cheap clone over `Arc<RwLock<Option<Arc<Catalog>>>>`
  with `lookup(&ModelId) -> Option<ModelInfo>`, `empty()` and `loaded(Catalog)`.
  One handle is created per process at the real entry points in `src/main.rs`
  (`run_app` and the daemon branch), which also spawn its refresh once, at
  startup only; a long-lived daemon keeps the catalog it loaded until
  `/restart`. The handle reaches the Host through `HostInputs` and every loop
  through `LoopWiring.models`; child loops receive the same handle.
  `MisoApp::new` and `Host::new` never fetch, so tests pass
  `ModelCatalog::empty()` and never touch the network or the real cache.

### Provider (`src/provider/`)

- `ProviderEvent::Usage(ProviderUsage)` where
  `ProviderUsage { tokens: TokenCounts, billed: Option<MicroUsd> }`.
  `TokenCounts` and `MicroUsd` live in the Provider layer's types, and the Agent
  imports them, keeping the dependency pointing downward.
- `events.rs` reads usage from `/response/usage`, falling back to `/usage`
  (the rule `ResponseOutcomePayload` already uses), on `response.completed`,
  `response.done`, `response.incomplete` and `response.failed`. It emits
  `Usage` immediately before the terminal `Done` or `Error` it already emits,
  in `process_sse_messages`, so `parse_response_event` keeps its shape. It
  applies the rules in [Wire usage](#wire-usage). No backend-specific code.

### Agent (`src/agent/`)

- `ProviderCall::start` captures the call's `ModelId` and carries it through
  `CallPhase::Starting` and `CallPhase::Streaming`, because a same-provider
  `/model` change applies to the Session's settings mid-stream. `ProviderCall`
  owns the `ModelCatalog` handle.
- `apply_event` gains a `Usage` arm. It looks up the captured `ModelId`, builds
  the `CallUsage` and calls `live.change(record_usage)`. The cost is Billed
  when `billed` is present, else Estimated when the catalog has a price, else
  Unknown. `Usage` is excluded from the guard that accepts submitted child
  results on the first provider event, so a `Usage` followed by an `Error`
  still reverts them.
- `src/agent/agent_loop.rs` is at 983 lines; the wiring it gains must keep it
  at or under 1000. If it does not fit, the coordinator set-up in
  `agent_task_with_subagents` moves to `root_subagents.rs` first.
- `record_usage` and `UsageRecorded` follow the `replace_todos` pattern.
- `import_child_result` also emits `UsageAbsorbed` with the child Session's
  `usage`, so replaying the root's log reproduces the totals without the child's
  log.

### UI (`src/ui/`)

- `StatusBarProps` gains `usage: SessionUsage`, selected from the published
  Session. It stays behind the existing `Memo` and is compared with `==`.
- `status_bar_line(model, git, usage, theme)` appends the segment after the diff
  stat. Pure `format_tokens` and `format_cost` helpers live in `footer.rs`.

### Test seams

| Unit | Seam |
|---|---|
| Wire parsing | Inline SSE bytes into `process_sse_messages`; assert the `ProviderEvent` list, including absent and malformed usage |
| `usage.rs` | Pure unit tests of `record`, `absorb`, `estimate`, `context_percent` |
| Session | Apply `record_usage` and import a child result; fold the events; reload a Session Log written before this feature and see zero usage |
| Agent | In-crate `LoopHarness` (the `tests/agent_loop` suite cannot inject a catalog): scripted `Usage` then `Done` or `Error`; `ModelCatalog::loaded`; assert the published `Session.usage` for billed, estimated, unknown and empty-catalog cases, a mid-stream model switch, and `Usage` then `Error` still reverting submitted child results |
| Catalog | `parse` on a small fixture; `refresh` with a temp directory, injected fetcher and clock (fresh, stale, missing, corrupt, fetch failure) |
| UI | `status_bar_line` text and spans; `StatusBar` drawn on a `TestBackend` |

### Existing modules that grow

| Module (lines) | Gains |
|---|---|
| `src/provider/types.rs` (162) | `Usage` variant, `ProviderUsage`, `TokenCounts`, `MicroUsd` |
| `src/provider/responses_client/events.rs` (607) | Usage parsing on terminal events |
| `src/agent/agent_loop/provider_call.rs` (509) | Captured `ModelId`, catalog handle, `Usage` arm |
| `src/agent/agent_loop.rs` (983) | `models` on `LoopWiring`, kept at or under 1000 lines |
| `src/agent/subagents.rs` (748), `src/agent/agent_loop/child_run.rs` (165) | `CoordinatorConfig` carries the handle to child loops |
| `src/agent/types.rs` (452), `src/agent/types/durable.rs` (278) | `usage` field, `same`, `Default`, `RawSession` default |
| `src/agent/types/event.rs` (775) | `UsageRecorded`, `UsageAbsorbed` and their folds |
| `src/agent/types/session_deciders.rs` (304) | `record_usage`; `import_child_result` absorbs |
| `src/ui/views/footer.rs` (249), `src/ui/views/status_bar.rs`, `src/ui/realm/components/status_bar.rs` (253) | Props, segment, formatting |
| `src/main.rs` | Create the `ModelCatalog` and spawn its refresh in `run_app` and the daemon branch |
| `src/daemon/host.rs` | `HostInputs` carries the handle into `LoopWiring` |
| `src/fs_private.rs` | `cache_dir_from` helper |

## API Design

Miso exposes no HTTP API; the contracts are what it reads and writes.

### Wire usage

Read from `response.usage` (or a flat `usage`) on `response.completed`,
`response.done`, `response.incomplete` or `response.failed`:

```json
{"input_tokens":1200,"input_tokens_details":{"cached_tokens":800},
 "output_tokens":300,"output_tokens_details":{"reasoning_tokens":120},
 "cost":0.00042}
```

- `input_tokens` and `output_tokens` are required. If either is missing or not
  a non-negative integer, no `Usage` event is emitted and the stream continues.
- `cached_tokens` defaults to 0 and is capped at `input_tokens`.
- `cost` must be a finite number ≥ 0; it is rounded to the nearest micro-USD.
  Anything else counts as absent.
- When `is_byok` is JSON `true` and `cost_details.upstream_inference_cost` is a
  finite number ≥ 0, the billed cost is `cost` plus that upstream cost
  (saturating, in micro-USD), because OpenRouter's `cost` then covers only its
  own fee. Otherwise (`is_byok` absent or not `true`, or the upstream cost
  missing or malformed) the billed cost is `cost` alone.
- `reasoning_tokens` is ignored; it is already inside `output_tokens`.

### models.dev fields

- `[provider].models[id].cost.{input, output, cache_read}`: USD per 1M tokens,
  converted to micro-USD per 1M tokens. A missing or negative `input` or
  `output` means no price.
- `[provider].models[id].limit.context`: the context window.
- `[provider].models[id].limit.input`: the input limit, when present. Context
  fill measures the prompt against it. A missing, malformed or 0 `limit.context`
  or `limit.input` is absent.
- `provider` is `openai` or `openrouter` (from `ModelId.provider()`); `id` is
  `ModelId.model()` unchanged.
- Unknown fields are ignored.

### Error handling

Usage and the catalog never fail a turn or block the UI. Malformed usage means
no event; a missing price means Unknown cost; catalog failures are logged with
`tracing` and leave the previous catalog in place.

### Events

No new protocol messages or Client requests. Usage travels in the existing
`Snapshot` and `Committed` messages.

## Data Model

### Session Events (Session Log lines)

`SessionEvent` is internally tagged (`#[serde(tag = "type")]`); the field
names below are illustrative of shape:

```json
{"type":"UsageRecorded","usage":{"tokens":{"input":1200,"cached":800,"output":300},
  "cost":{"Billed":420},"context":{"used":1500,"window":400000}}}
{"type":"UsageAbsorbed","usage":{"tokens":{"input":5000,"cached":0,"output":900},
  "cost":100000,"cost_incomplete":false,"last_call":{"used":5900,"window":200000}}}
```

`CallCost` serialises as `{"Billed":n}`, `{"Estimated":n}` or `"Unknown"`, with
`n` in micro-USD. `UsageAbsorbed` carries the child's whole `SessionUsage`; the
fold ignores its `last_call`.

### Session field

```json
"usage":{"tokens":{"input":0,"cached":0,"output":0},"cost":0,
 "cost_incomplete":false,"last_call":null}
```

`#[serde(default, skip_serializing_if = "SessionUsage::is_empty")]`, so older
Sessions load with zero usage and Sessions without usage serialise exactly as
today (the golden fixtures round-trip unchanged). The `Created` snapshot and the
folded events must agree; a `src/session_store/log_tests.rs` case checks it.

### Cache file

The raw `api.json` bytes at `$XDG_CACHE_HOME/miso/models-dev.json`, else
`~/.cache/miso/models-dev.json`. Its age is its mtime. An unparseable cache
counts as missing.

### Migrations

None. The field defaults and the events are additive.

## Trade-offs

### Alternatives considered

- **Usage on each Assistant Turn, totals derived.** Gives a per-turn breakdown
  nobody asked for, and grows `assistant_turn.rs`, its `same` and the subagent
  attribution.
- **Store tokens only, price at display time.** Needs the catalog in every
  Client (a protocol change), still needs OpenRouter's billed cost stored, and
  rewrites history whenever models.dev changes.
- **A `usage` field on `ProviderEvent::Done`.** Touches 131 construction sites.
- **Cost as `f64`.** Breaks `Eq` on `ProviderEvent` and `Session` and makes
  replay depend on float rounding.
- **A bundled models.dev snapshot.** Miso cannot reach a model offline anyway,
  and the snapshot needs maintaining.
- **Usage from response headers.** Neither Provider sends it there; totals are
  known only when the stream ends.

### Why this approach wins

The Session Log keeps the per-call history and the Session keeps only the
totals the UI needs. It reuses the todos pattern, leaves the files at the size
limit almost untouched, and needs no protocol change.

### Known limitations

- Pricing tiers above 200k/272k tokens are ignored, so estimates for very long
  contexts are low.
- Calls recorded before the catalog loads, or for models models.dev lacks, have
  Unknown cost (`$0.42+`) and are never repriced.
- Cache-write tokens are not tracked.
- On the ChatGPT OAuth backend the cost is an API list-price estimate, not a
  charge.
- `/new` starts a new Session, so totals start from zero.
- A call cancelled mid-stream records no usage: no terminal event arrives,
  though the provider may still bill it.
- The catalog is refreshed only at process start, and only when its cache is
  more than a day old; a long-lived daemon uses the catalog it loaded until
  `/restart`.
- Older builds cannot read Session Logs or `Committed` updates that contain
  usage events; the first daemon release's `MIN_SUPPORTED` covers this.
- Context fill excludes the next prompt; it reflects the last completed call.

## Terminology

New terms for `src/agent/CONTEXT.md`, to be added with the implementation:

- **Call Usage**: the tokens and cost of one Provider Call.
- **Session Usage**: a Session's running totals of Call Usage, including
  absorbed subagent usage, and its last call's Context Fill.
- **Context Fill**: the last root Provider Call's prompt against the model's
  input limit, or its tokens against the context window when no input limit is
  known.
- **Model Catalog**: per-model prices and context windows from models.dev.
  _Avoid_: price table, agent catalog (`AgentCatalog` is the subagent
  definitions catalog).

## Open Questions

None.
