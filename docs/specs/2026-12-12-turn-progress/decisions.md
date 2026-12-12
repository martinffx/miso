# Unattended Decisions

## T1: plan omits a `Config` literal that the new field breaks

- **Answer:** Added `src/config/tests/startup.rs` to T1 and set `spinner_verbs: SpinnerVerbs::default()` in its explicit `Config { .. }` fixture.
- **Why:** It is the only E0063 site (`src/config/tests/startup.rs:5`); commit df9badc6 fixed the same fixture the same way when `permissions` was added. `Default` matches a missing key (design: only config defaults to verbs on).
- **Source:** Loop batch 1
