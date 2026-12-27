# Timings

Seconds, median of three, on a 10-core Mac (macOS 26, kache on) with nothing else building. Each sample makes a new one-line code edit in the area, so kache cannot serve it, then runs `cargo test --no-run` (build) and that area's tests (test).

| Phase | UI build / test | Agent build / test | Provider build / test | Core build / test | New worktree build | Tests passed |
|---|---|---|---|---|---|---|
| Baseline (`269fd785`, 27 Dec 2026) | 19.8 / 5.9 | 17.1 / 18.2 | 17.2 / 4.4 | 15.8 / 2.7 | 70.1 (one sample) | 5598, 6 ignored |
