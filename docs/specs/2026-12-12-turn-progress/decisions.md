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
