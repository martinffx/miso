# Timings

Seconds, median of three, on a 10-core Mac (macOS 26, kache on) with nothing else building. Each sample makes a new one-line code edit in the area, so kache cannot serve it, then runs `cargo test --no-run` (build) and that area's tests (test).

| Phase | UI build / test | Agent build / test | Provider build / test | Core build / test | New worktree build | Tests passed |
|---|---|---|---|---|---|---|
| Baseline (`269fd785`, 27 Dec 2026) | 19.8 / 5.9 | 17.1 / 18.2 | 17.2 / 4.4 | 15.8 / 2.7 | 70.1 (one sample) | 5598, 6 ignored |
| P4, after `miso-core` and `miso-session` (`1219f09c`) | 13.9 / 4.9 | 12.2 / 16.6 (one sample) | 13.0 / 4.1 (one sample) | 3.5 / 2.7 | not measured | 5598, 6 ignored |

Core after P4 is `cargo test -p miso-core`, the whole crate; the baseline ran one module's tests inside the single crate. An edit in `miso-session` takes 1.8 / 4.1. An edit in core still recompiles every crate above it when those are built too.

An empty commit recompiles only the `miso` package. `miso-core` and `miso-session` stay fresh.

P3 has no row of its own.

## After P6: the UI crates (`8d31eb3d`)

An edit in one UI crate, then `cargo test -p <crate>` for that whole crate. The baseline UI row above built the single crate and ran only the UI tests.

| Edit in | Build / test |
|---|---|
| `miso-ui-views` | 2.4 / 2.4 |
| `miso-ui-components` | 2.8 / 1.1 |
| `miso-ui-store` | 1.8 / 0.9 |
| `miso-ui` | 5.0 / 3.4 |

These cover the edited crate only; building the `miso` binary as well was not timed. The agent's builds took 38.1, 44.8 and 12.0, too uneven to give a median, with tests at 19.9. The agent is still in the `miso` package, so P6 was not expected to speed it up.

An empty commit still recompiles only the `miso` package.
