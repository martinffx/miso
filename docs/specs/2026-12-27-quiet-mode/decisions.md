# Unattended Decisions

## T1 — Scrollback tests still call the original level Quiet

- **Answer** — Rename the local variable and assertion message in `crates/ui/app/src/realm/stream_section.rs`. Keep the assertions intact.
- **Why** — The design renames the old level at every use. The plan omitted this test file from T1.
- **Source** — `feat/verbose-quite`, batch 1.

## T1 — Scrollback bypassed the level selector

- **Answer** — Use the selector for both live commits and exit output in `stream_section.rs`. This extends the earlier test-only change.
- **Why** — The store can hold Quiet after Verbose. Reading the raw field at lines 62 and 81 would bypass the Normal fallback.
- **Source** — `feat/verbose-quite`, batch 1.

## T1 — Two more tests refer to the former default

- **Answer** — Rename the local in `fullscreen/exit_flush.rs` and correct the comment in `scrollback_resize.rs` now. T8 still owns the integration coverage.
- **Why** — Both references describe Normal. Changing them with the other renames keeps the tests consistent.
- **Source** — `feat/verbose-quite`, batch 1.
