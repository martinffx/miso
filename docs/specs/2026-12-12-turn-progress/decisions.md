# Unattended Decisions

## T1: plan omits a `Config` literal that the new field breaks

- **Answer:** Added `src/config/tests/startup.rs` to T1 and set `spinner_verbs: SpinnerVerbs::default()` in its explicit `Config { .. }` fixture.
- **Why:** It is the only E0063 site (`src/config/tests/startup.rs:5`); commit df9badc6 fixed the same fixture the same way when `permissions` was added. `Default` matches a missing key (design: only config defaults to verbs on).
- **Source:** Loop batch 1

## T2: a finished Session keeps its tally, a reloaded one does not, so `==` tests fail

- **Answer:** `Session::fold` resets `turn_output` to default, unconditionally, when a `TurnUpserted` Assistant header is Finalized or Interrupted. `LiveState` keeps its derived `PartialEq`.
- **Why:** Finalize and interrupt are logged events folded identically by the Agent, every Replica and log replay, so live and replayed Sessions agree. The UI only shows tokens for the open Assistant Turn, and finished-turn figures are out of scope. A manual `PartialEq` ignoring the field would hide Agent/Replica drift (US-3).
- **Source:** Loop batch 1

## T2: one test reads back a Session that is still mid-turn

- **Answer:** `a_log_seeded_with_a_streaming_turn_holding_a_tool_checkpoint_reads_back` (`src/session_store/tests/legacy_records.rs:74`) compares the Session via `durable_value()` and the rest of the record with `==`.
- **Why:** A Session Log holds no live state by design (design Data Model; `live.rs:1`), so a mid-turn tally cannot survive a read. `durable_value` is the existing helper for this comparison (`event.rs:471-476`). The assertion still checks every durable field.
- **Source:** Loop batch 1

## T1 review: what config words become Spinner Verbs

- **Answer:** The config parse trims each word, drops blank ones and strips a trailing `…` or `...`, so the row never shows `……`. A list with no words left is `Off`. `Custom` holds a non-empty type, so `verb_for` cannot divide by zero.
- **Why:** ADR-0003 (parse once into a type that holds only valid values); design US-4 (`[]` behaves as `false`; `…` is appended).
- **Source:** Loop batch 1 review

## T2 review: Snapshots carry any non-default tally

- **Answer:** `live_changes` writes `LiveChange::TurnOutput` whenever the tally is not `Default`, not only when it has a turn.
- **Why:** A `UsageRecorded` outside a started turn leaves `recorded > 0` with no turn id; carrying it keeps a Replica's `LiveState` equal to the Agent's (US-3).
- **Source:** Loop batch 1 review

## T4: a run with no whole second and no tokens yet would read `(0s)`

- **Answer:** `live_activity_status` draws the parenthesis only when elapsed is at least 1 s or the count is above 0, so the first second reads `⠋ Fermenting…`. `activity_props` still builds progress whenever a Current Run exists.
- **Why:** No acceptance criterion requires `(0s)`. Design Architecture > UI says the fixed test wall clock keeps existing `working...` assertions passing, and plan T4 requires them unchanged; `(0s)` breaks two of them (`interrupt_hold.rs:104`, `stream_replanning.rs:43`).
- **Source:** Loop batch 2

## Review round 1: steering answered after the Assistant Turn ends kept restarting the Current Run

- **Answer:** A Finalized or Interrupted Assistant Turn ends the Current Run only when no User Turn that started before that turn ended follows it. A steering turn queued while the Assistant Turn was open joins the run, so `first` and `started_at` (elapsed and verb) stay. A User Turn submitted after the turn ended starts a new run. The Turn Output still belongs to one Assistant Turn, so the count restarts when the steer's Assistant Turn starts.
- **Why:** The loop always ends the open Assistant Turn before it answers a steer (`settle_turn` interrupts it at a tool boundary; a text-only response is Finalized first), so the old rule reset elapsed and the verb on every answered steer, which breaks US-1 ("elapsed keeps counting from the Current Run's start") and US-4 ("steering included"). Both timestamps come from the Agent's clock. The turns cannot separate a cancel with a queued turn from a steer; both go straight on to answer the queued turn, so keeping the run fits. Recording the interrupt's cause would add state.
- **Source:** spec-finish review round 1 (F1)

## After review: the row hid between a tool call and the next call's first event

- **Answer:** An Assistant Turn awaiting its tool response counts as working, so the spinner, verb, elapsed time and tokens stay up while tools run and the next call starts. It hides only while an Approval or Question waits on the user; an answer counts as given as soon as it is sent. `Activity::AwaitingToolResponse` and its `awaiting tool response` text are deleted. A Ready User Turn is still not work: one kept after a provider error must not block the exit.
- **Why:** The turn turns Streaming again only when the next call's startup resolves (`CallEvent::Started`), which can take seconds, so after answering a prompt the UI looked idle. Martin chose the whole-run spinner, the optimistic answer and one row text in a grilling session.
- **Source:** Martin, after review
