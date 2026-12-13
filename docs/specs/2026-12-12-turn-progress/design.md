# Turn Progress: elapsed time, output tokens and a verb in the Activity Row

## Problem
During a long turn, the Activity Row shows only `⠋ working...`. Users can't tell how long the turn has run or whether the model is still producing output. Every Miso user hits this, on every Provider Profile. Today they just wait.

The row is also plain: every turn says `working...`. A playful verb per turn (`Razzmatazzing…`, `Misoing…`) gives Miso some character, and users who want the plain word or their own words can configure it.

## Scope
**In scope**
- Turn elapsed time in the Activity Row while the spinner shows.
- The current turn's output tokens: estimated live from streamed text, exact once each Provider Call ends.
- The same numbers on every Client, including one that reattaches mid-turn.
- A verb per turn from a built-in list of 20, replaceable or switched off with `spinner_verbs` in `miso.toml`.

**Out of scope**
- A phase label (`thinking`, `responding`, effort).
- Keeping the figures on finished turns, or saving them in the Session Log.
- Subagent output in the parent's row.
- Estimating tool-call arguments or hidden reasoning while they stream.
- A `/config` toggle for the verbs; `miso.toml` only.
- Rotating the verb during a turn.
- Generating verb lists with a model (a later spec).

## User Stories
All **must**.

**US-1: See how long the turn has run**
- Given a turn is working (the spinner shows), when 16 s have passed since the Current Run began, then the row reads `⠋ Fermenting… (16s)` (verbs on) or `⠋ working... (16s)` (off).
- Elapsed is whole seconds. From 60 s it reads `1m 05s`, and from an hour `1h 02m`.
- Tool runs count. The row is visible whenever the spinner shows.
- Given the user steers mid-turn, then elapsed keeps counting from the Current Run's start.
- Given subagent results wake an idle Session, then elapsed counts from the new Assistant Turn's start, not the old submit.
- Given a submission the Agent has not answered yet (no turn in the Session), then the row reads `⠋ working...` with no parenthesis.

**US-2: See the turn's output tokens as they stream**
- Given 3,544 bytes of response and reasoning text streamed in this turn and no call finished, then the row reads `⠋ Fermenting… (16s · ↓ 886 tokens)`.
- Given a call finishes with 1,200 exact output tokens, then on the next frame the count is 1,200 plus the estimate for text streamed since.
- Given a new user turn is submitted after a finished turn, then the previous turn's count is never shown: no token part until the new Assistant Turn streams.
- Given the count is 0, then the token part is omitted: `(16s)`. Given neither a whole second nor a token yet, the parenthesis is omitted: `⠋ Fermenting…`.
- Counts read `999`, `1.2k`, `3.4M`, the same as the Status Bar.

**US-3: The same numbers on every Client**
- Given two TUIs attached to the same running turn, then both rows show the same count, elapsed time and (with the same `spinner_verbs`) verb.
- Given a TUI that reattaches mid-turn (lag resync, reconnect, `miso --continue`), then its count matches the Agent's from the first frame after the Snapshot.

**US-4: A verb per turn**
- Given no `spinner_verbs` key (or `spinner_verbs = true`), when a turn starts, then the row shows one verb from the built-in list, with `…` appended, and keeps it until the turn ends, steering included.
- Given the next Current Run, then the verb is picked again: it may differ.
- Given `spinner_verbs = false`, then the row shows `working...` as today.
- Given `spinner_verbs = ["Cooking", "Hyperspacing"]`, then the verb comes from that list only.
- Given `spinner_verbs = []`, then it behaves as `false`. Words are trimmed, blank ones dropped and a trailing `…` or `...` stripped; a list with no words left behaves as `false`.
- Given an invalid value (e.g. a number), then config loading fails with a message naming `spinner_verbs`, as other invalid keys do.

Built-in list: Razzmatazzing, Cooking, Noodling, Hyperspacing, Misoing, Fermenting, Simmering, Umami-ing, Bamboozling, Kerfuffling, Lollygagging, Discombobulating, Flibbertigibbeting, Shenaniganing, Hornswoggling, Gallivanting, Skedaddling, Whatchamacalliting, Wibbling, Zhuzhing.

## Constraints
- `Session` and `LiveState` derive `Eq`: integers only, saturating arithmetic.
- The 1000-line file limit is hard. `event.rs` (783) gains about 5 lines; `config.rs` (891) about 6, with the `SpinnerVerbs` type in a new file.
- No change to the Session Log or `SessionEvent`. One new `LiveChange` variant crosses the wire. As in the token-usage spec, no daemon has been released, so `MIN_SUPPORTED` stays `0.1.0`; the first release sets it to its own version.
- Layering (ADR-0008/0014): the UI reads the published Session through the Agent Store and never imports providers. Selectors are O(1) (ADR-0013): Session scans happen once per version of the turns.

## Context
- Every TUI is a Daemon Client (`src/main.rs:294`, `src/app/remote.rs`). There is no in-process UI.
- The Activity Row: `ActivityProps` (`src/ui/views/activity.rs`) → `live_activity_status` (`src/ui/views/thinking_indicator.rs:18`), selected by `activity_props` (`src/ui/realm/components/activity.rs:25`, also called from `run.rs` and `submit.rs`) and cached in a `Memo`.
- `SessionTurn::of` is scanned once per version of the turns by `SessionTurnMemo` (`src/ui/store/turn.rs:250-301`).
- One Assistant Turn spans every Provider Call of a run. `LiveDelta::AssistantTurnStarted` is created only in `accept_submitting_turn_on_first_provider_event` (`src/agent/agent_loop/provider_call.rs:550-570`), at the model's first event. Follow-on calls use `resume_assistant_continuation` (a `TurnUpserted`). The same function marks the Submitting user turn Done, so no user turn stays open while the model streams.
- Steering inserts a Pending user turn after the streaming Assistant Turn (`event.rs:519-523`). Subagent results can start an Assistant Turn with no new user turn (`provider_call.rs:553-558`).
- Streamed text reaches the Session as `LiveDelta::TextChunk` / `ReasoningChunk`, folded by `Session::stream` (`src/agent/types/event.rs:321`) on the Agent and on each Replica. A reasoning change to an item already logged is committed as an `ItemUpserted` instead (`stream_or_log_reasoning`, `assistant_turns.rs:46-62`).
- Tool-call argument deltas are buffered in `ToolCallAssembly` (`src/agent/agent_loop/tool_call_assembly.rs:119`) and never streamed.
- Exact usage arrives once per root call as `SessionEvent::UsageRecorded`, folded by `Session::fold` (`event.rs:269`, `:300`). Child usage arrives as `UsageAbsorbed`. There is no per-turn figure.
- `LiveState` (`src/agent/types/live.rs:62`) holds live-only, published, unsaved state. A Snapshot rebuilds it from the `LiveChange`s that `live_changes` writes (`src/protocol/encode.rs:74`).
- The frame clock `Clock` is a monotonic `Instant` (`src/ui/realm/components/prompt.rs:21`). `begin_frame` dispatches `UiAction::Phase` (`src/ui/realm/run.rs:146`). Turn `started_at` is wall-clock `DateTime<Utc>`.
- Startup config reaches the UI through `StartupSelectionMetadata` (`src/ui/realm/run/startup.rs:9`), built from `&Config` by `selection_metadata` (`src/app.rs:25-47`) and read in `build()` (`run/build.rs:90`).
- `format_tokens` already exists (`src/ui/views/footer.rs:100`).

| Concern | Existing solution | Decision | Current requirement |
|---|---|---|---|
| Current Run | `SessionTurn::of` in `SessionTurnMemo` | modify: also derives the Current Run | One anchor for elapsed, verb and tokens (US-1, US-2, US-4) |
| Frame clock | monotonic `Clock`, `UiAction::Phase` per frame | modify: Phase also carries wall time | Compare with wall-clock `started_at`; fakeable in tests (US-1) |
| Streamed text on every Client | `Session::stream` for `TextChunk`/`ReasoningChunk` | modify: also counts bytes | Live estimate on every Client (US-2, US-3) |
| Tool-call argument deltas | buffered, never streamed | reuse: exact at call end | — |
| Exact call output | `UsageRecorded` fold | modify: also updates the turn tally | Exact figure at call end (US-2) |
| Turn boundary | `AssistantTurnStarted` delta | reuse: resets the tally and tags it | Count the current turn only (US-2) |
| Live-only state | `LiveState` | modify: `turn_output` field | No log format change |
| Reattach | `live_changes` → `Snapshot.live` | modify: carries the tally | Count survives reattach (US-3) |
| Startup config to UI | `StartupSelectionMetadata` | modify: carries `SpinnerVerbs` | US-4 |
| Token formatting | `footer::format_tokens` | reuse | Same format as the Status Bar (US-2) |
| Turn Output tally | — | new: `TurnOutput` | US-2, US-3 |
| Config key | `RawConfig` → `Config` | modify: `spinner_verbs` | US-4 |
| Verb choice | — | new: `SpinnerVerbs` | US-4 |

## Architecture
**Turn Output (Agent types, functional core)**
- `TurnOutput` (new, `src/agent/types/usage.rs`): `{ turn_id: Option<TurnId>, recorded: u64, streamed_bytes: u64 }`. It counts one Assistant Turn's output tokens, exact for finished calls and estimated for the one streaming.
  - `start(turn_id)`: a fresh tally for that turn.
  - `stream(bytes)`: adds to `streamed_bytes`.
  - `record(output)`: adds to `recorded` and zeroes `streamed_bytes`.
  - `tokens_for(turn_id) -> Option<u64>`: `recorded + streamed_bytes.div_ceil(4)` when the tally belongs to `turn_id`, else `None`.
- Folds (`event.rs`):
  - `Session::stream`: `AssistantTurnStarted` → `start(turn_id)`; `TextChunk`, `ReasoningChunk` → `stream(text.len())`.
  - `Session::fold`: `UsageRecorded` → `record(usage.tokens.output)`; a `TurnUpserted` Assistant header that is Finalized or Interrupted → reset to default, so a live Session and its log replay agree.
- `LiveState.turn_output: TurnOutput` with an accessor; it joins the exhaustive `Same` destructure.
- `LiveChange::TurnOutput(TurnOutput)`: `LiveState::apply` sets it. `live_changes` (`protocol/encode.rs`) writes it whenever the tally is not default, so a Snapshot restores it. The Agent never emits it during a turn; the folds above keep every Replica in step.

**Current Run (UI store)**
- The Current Run is the turns since the last run ended. A Finalized or Interrupted Assistant Turn ends it only when no User Turn that started before that turn ended follows it (the loop ends the open Assistant Turn before it answers a steer, so that User Turn joins the run). A later User Turn, or an open Assistant Turn right after a finished one (a subagent wake), starts a new run. `SessionTurn::of` derives `current: Option<CurrentRun>`, with `CurrentRun { first: TurnId, started_at: DateTime<Utc>, assistant: Option<TurnId> }`:
  - `first` / `started_at`: the run's first turn (the submitted user turn, or the Assistant Turn a subagent wake started). Steering appends to the run, so neither moves.
  - `assistant`: the run's open Assistant Turn, if any.
- It is computed once per turns version in `SessionTurnMemo`, so selectors read it in O(1).

**UI**
- `UiAction::Phase` carries `now: DateTime<Utc>` from an injected `WallClock` (`Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>`, next to `Clock`); `UiState.now` holds it.
- `SpinnerVerbs` reaches the UI Store through `StartupSelectionMetadata`; `build()` dispatches it. `UiState::default()` and the test `RuntimeOpts` use `SpinnerVerbs::Off` and a fixed wall clock, so existing `working...` assertions hold. Only config defaults to verbs on.
- `activity_props` reads the Current Run, `live().turn_output().tokens_for(assistant)`, `UiState.now` and `SpinnerVerbs`, and builds `Working { verb: Option<Arc<str>>, progress: Option<TurnProgress> }`, with `TurnProgress { elapsed_secs: u64, output_tokens: u64 }`. Elapsed clamps at 0. Its signature does not change.
- `ActivityProps` gains `working: Option<Working>`, set only while the spinner shows (as `phase` is), so a hidden row's props stay still.
- `live_activity_status(tick, working)` draws the parenthesis only once there is a whole second or a token, and formats `⠋ Fermenting… (16s · ↓ 886 tokens)`, using `format_tokens` and a new whole-seconds `format_duration` (`16s`, `1m 05s`, `1h 02m`).

**Spinner Verbs (config)**
- `SpinnerVerbs` (new, `src/config/spinner_verbs.rs`): `Off | Default | Custom(CustomVerbs)`, where `CustomVerbs` is a non-empty word list only the config parse builds. `RawConfig.spinner_verbs` deserializes untagged from a bool or a list of strings, and `Config::try_from` turns it into `SpinnerVerbs` once: `true`/missing → `Default`, `false`/`[]`/all-blank → `Off`, a list → `Custom`.
- `SpinnerVerbs::verb_for(first: TurnId) -> Option<&str>`: `None` when `Off`, otherwise the entry at `first.as_u128() % len`. Turn ids are random UUIDv4, so this is evenly spread, stable and the same on every Client, with no RNG or stored choice.

**IO:** only the injected wall clock. **External seam:** `spinner_verbs` is parsed at config load; byte counts come from deltas the provider seam already parsed.

**Test seams**
- `TurnOutput`: unit tests.
- Folds: `event_tests` drive `stream`/`fold` and assert on `live().turn_output()`, including a reasoning change committed as an `ItemUpserted` (not counted).
- Reattach: a protocol test checks that a Snapshot's `live` rebuilds the tally.
- Current Run: `SessionTurn::of` tests for submit, streaming, steering, a subagent wake and a finished run.
- Row text: `ActivityProps` table tests with and without verb and progress.
- `SpinnerVerbs`: config-load tests for `true`, `false`, `[]`, a list, a missing key and an invalid value; `verb_for` is stable and in range.
- End to end: a run test with a fake wall clock and verbs on asserts the drawn row.

| Module | Gains |
|---|---|
| `src/agent/types/usage.rs` | `TurnOutput` and tests |
| `src/agent/types/live.rs` | field, accessor, `Same` arm, `LiveChange::TurnOutput` |
| `src/agent/types/event.rs` | ~5 fold lines |
| `src/protocol/encode.rs` | tally in `live_changes` |
| `src/ui/store/turn.rs`, `src/ui/store/turn/current_run.rs` | `SessionTurn`; `CurrentRun` and its scan (`current_run.rs`) |
| `src/ui/store/ui.rs` | `now`, `SpinnerVerbs` and their actions |
| `src/ui/realm/run.rs`, `run/build.rs`, `run/startup.rs`, `app.rs` | wall clock and `SpinnerVerbs` wiring |
| `src/ui/realm/components/activity.rs` | `Working` selection |
| `src/ui/views/activity.rs`, `thinking_indicator.rs` | props field, formatting, tests |
| `src/config.rs` | `spinner_verbs` in `RawConfig`/`Config` |
| `src/config/spinner_verbs.rs` (new) | `SpinnerVerbs`, built-in list, `verb_for`, tests |

**Terminology:** **Turn Output** is one Assistant Turn's output tokens, exact for finished calls and estimated for the streaming one; avoid "Turn Usage" (Usage means tokens plus cost). **Current Run** is the turns after the last finished Assistant Turn: what the Activity Row calls "the turn". **Spinner Verb** is the word the Activity Row shows for a working turn. (The `CONTEXT.md` files are updated during implementation.)

## API Design
One new wire variant, `LiveChange::TurnOutput(TurnOutput)`, sent only in `Snapshot.live`. No new `Action`, `SessionEvent` or `LiveDelta`. New config key:

```toml
spinner_verbs = true                         # default: the built-in list
spinner_verbs = false                        # off: "working..."
spinner_verbs = ["Cooking", "Hyperspacing"]  # your own words; "…" is appended
```

## Data Model
No saved-data changes. `TurnOutput` lives only in `LiveState` (`#[serde(skip)]`). A replayed log folds `UsageRecorded` into it, which does no harm: tokens show only for the Current Run's open Assistant Turn.

## Trade-offs
- **Chosen:** a tally folded from deltas every Client already applies, restored by Snapshots. No per-delta messages, and the numbers agree everywhere.
- **Rejected:** UI-only derivation from a turn-start baseline (history-dependent, wrong after reattach). Saving per-turn output on the Assistant Turn (changes the log format for a live-only display). "Last user turn" as the anchor (moves on steering, stale before the first event).
- **Spinner Verbs rejected:** random choice per turn (needs a stored choice to stay stable across frames and Clients); rotating during a turn (more motion, not asked for); a separate on/off key plus list key (two keys whose combinations need rules).
- **Limitations**
  1. bytes/4 is rough. Hidden or encrypted reasoning, tool arguments, whole reasoning summaries (`ReasoningCompleted`) and reasoning committed as an `ItemUpserted` aren't counted while they stream, so the count stays flat and jumps at call end.
  2. Elapsed uses the wall clock, so a clock change mid-turn skews it. Negative values clamp to 0.
  3. Subagent output isn't counted.
  4. The verb comes from each Client's own config, so two Clients with different `spinner_verbs` show different words.
  5. Between submit and the Agent's answer there is no turn yet, so the row shows `working...` for a moment before the verb.

Decisions taken during implementation are recorded in `decisions.md`.

## Open Questions
None.
