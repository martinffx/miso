# ADR-0025: Workspace Crates

## Status

Accepted. Reverses the earlier decision to stay one crate (`miso-xrq5`). Amends [ADR-0008](0008-event-driven-layered-architecture.md). The design is in [`specs/2026-12-26-workspace-crates/design.md`](../specs/2026-12-26-workspace-crates/design.md).

## Context

Miso was one crate. It grew from about 112k lines (5 December) to 240k, and an edit anywhere recompiled all of it. A new worktree rarely got a cache hit. The layers of ADR-0008 were checked only in review.

## Decision

- **Cargo workspace, cut along existing seams.** Crates sit under `crates/`, grouped as core, provider, agent, daemon and ui; `src/` is the `miso` binary. There are no umbrella crates that only re-export. The spec has the layout and what each crate may import.
- **Extraction is step by step.** `miso-core`, `miso-session`, `miso-client`, the four UI crates (`miso-ui-components`, `miso-ui-store`, `miso-ui-views` and `miso-ui`), `miso-provider-http`, `miso-provider-claude`, `miso-tools` and `miso-agent` exist now, beside `claude-agent`. The rest follow the spec. Until a module's users move, `src/lib.rs` re-exports it under its old path.
- **Size.** A crate is 10-50k lines, tests included. Under 10k on purpose: `miso` (the binary), `miso-provider-claude` (a separate transport), `miso-client` (the one contract the Daemon and every Client share) and `claude-agent` (ported code under its own licence). The UI application is two crates, `miso-ui-views` and `miso-ui`, because together they pass 50k. `miso-agent` is close to it, at 47k; find a new seam before it passes.
- **Traits.** A seam gets a public trait when behaviour varies there: at least two adapters, counting a test fake that replaces something external. The trait lives with its consumer or in core, never with an implementation. With one implementation, a crate offers concrete types.
- **Surface.** `lib.rs` keeps modules private and lists what is public. `miso-core` is the exception, with flat public modules, because it is the shared vocabulary. `miso-ui-components` and `miso-ui-store` keep a few public topic modules, because the Views use many items from each. `unreachable_pub` is on.
- **Test helpers** shared between crates sit behind a `test-support` feature, enabled only from dev-dependencies. A test that needs two crates moves to the one that sees both.
- **One version.** Every `miso-*` crate inherits the workspace version, since the Client and Daemon compare it.
- **Core has no orchestration.** It holds data types and pure rules. It never reads the build commit; the binary does, so a commit alone does not change core's cache key.

## Considered Options

- **Stay one crate.** Rejected: the reason to (`miso-xrq5`) no longer holds at this size.
- **Three crates (core, ui, the rest).** Rejected: an agent edit would still compile about 128k lines.
- **One crate per vendor.** Rejected: `openrouter` would be under 1k lines, and most code is shared HTTP clients.
- **A trait in front of every crate.** Rejected: with one implementation a trait only copies its methods.

## Consequences

- The compiler enforces the layers between crates.
- An edit in core rebuilds everything, so core must stay stable.
- A full `miso` build after an edit still rebuilds the crates above it.
- `pub(crate)` no longer spans the codebase, so some items become `pub`.
- Log targets of moved code start with the crate's name (`miso_core::...`, `miso_session::...`). A `miso=` filter still matches them, by prefix.
