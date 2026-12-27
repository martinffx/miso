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

## After P9: the finished workspace (`c70d1f1a`)

An edit in one crate, then `cargo test -p <crate>` for that whole crate. The UI crates are in the P6 table above.

| Edit in | Build / test | Baseline for that area |
|---|---|---|
| `miso-agent` | 5.7 / 12.8 | 17.1 / 18.2 |
| `miso-tools` | 8.6 / 6.5 | not measured |
| `miso-provider-http` | 3.6 / 3.1 | 17.2 / 4.4 |
| `miso-daemon` | 4.1 / 8.0 | not measured |
| `miso-acp` | 4.0 / 3.3 | not measured |
| `miso-core` | 9.7 / 3.0 | 15.8 / 2.7 |

- The agent's build is the median of six later samples, 5.6 to 6.1. The first three were 18.2, 20.1 and 5.8, and the cause of the spread was not found. `miso-tools` (3.5 to 11.3) and `miso-core` (4.1 to 12.7) were uneven too and were not sampled again.
- The baseline ran an area's tests inside the single crate, so the test columns do not cover exactly the same tests.
- `cargo build` of the binary takes 5.6 after an edit in a View, 5.5 in the agent and 7.9 in core. There is no baseline for it.
- An empty commit recompiles only the `miso` package.
