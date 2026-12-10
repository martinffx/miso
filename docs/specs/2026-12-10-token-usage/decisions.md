# Unattended Decisions: token-usage

Decisions taken by spec-loop in place of the human. Review them in the PR.

## T7: the daemon's startup catalog refresh breaks the daemon integration tests

- **Answer:** `tests/daemon/harness.rs` seeds a fresh, empty catalog cache at `cache/miso/models-dev.json` (`{}`) and sets `XDG_CACHE_HOME` for every `miso` it runs. The daemon's startup refresh then finds a fresh cache and never fetches, so the test proxy sees only provider calls again. There are no production code changes and no assertion changes. `tests/daemon/harness.rs` is added to T7's files.
- **Why:** The design (lines 236-243) assumed only in-crate tests. `tests/daemon.rs` runs the real daemon branch through `HungProxy`, and its startup `CONNECT models.dev` broke the connection count at `tests/daemon.rs:198`. It also satisfied `wait_for_connections(1)` too early at `:209`, so the session was not found at `:221`. A test-only skip switch would add a production setting the design does not have. Loosening the count would weaken the tests and would not fix the race.
- **Source:** Loop batch 2

## src/model_catalog.rs:135: review flagged `ModelCatalog::loaded` as test-only production code

- **Answer:** Not fixed. `loaded` stays, with a `review-decision:` comment above it.
- **Why:** design.md "Handle" (line 236) and plan T3 name `loaded(Catalog)` as part of the public handle interface, and T3's validation tests it. The cited rule does not exist in anti-patterns.md, testing.md or ADR-0003. Those forbid asserting on private fields or on `cfg(test)`-only counters, not a public constructor that only tests call.
- **Source:** Finish review round 1
