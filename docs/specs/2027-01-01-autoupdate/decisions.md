# Autoupdate: Unattended Decisions

Decisions made while the plan was carried out without the user. They override `plan.json`.

## T1: files outside the plan

- **Answer:** `crates/core` depends on `semver`; `tests/daemon/harness.rs` can build a command for a given binary; `CONTEXT.md` defines Build. `miso --version` of a source build ends with `(source)`.
- **Why:** `Build` holds a version, the new tests need homes and a launcher, and the release workflow needs a way to see which kind it built.
- **Source:** `feat/autoupdate-clients`, batch 1

## T2: the version probe needs a bounded wait that `git_command.rs` already had

- **Answer:** Split `output_with_timeout` so that the probe shares its wait. Its signature and behaviour are unchanged. The probe also says whether the binary is a release.
- **Why:** A second copy of the wait loop would drift. Callers must not count a rebuilt source build as a newer release.
- **Source:** `feat/autoupdate-clients`, batch 1

## T3: what ends a reconnect, and documents amended early

- **Answer:** A `miso -p` that could not write its prompt at all still fails at once, since the prompt provably never arrived. Each later drop gets its own 60 seconds. The `miso -p` design, `docs/usage.md` and ADR-0015 are amended with the code instead of in T17.
- **Why:** The prompt must never be sent twice, and the documents would otherwise be wrong between pull requests.
- **Source:** `feat/autoupdate-clients`, batch 1
