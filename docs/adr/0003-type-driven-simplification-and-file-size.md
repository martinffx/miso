# ADR-0003: Type-Driven Simplification and File Size

## Status

Accepted

## Context

Several files grew large by accumulating loosely-typed state rather than by genuine complexity: `ui/realm/model.rs` (8.6k lines), `agent/loop_task.rs` (7.2k, now `agent_loop.rs`), `agent/types.rs` (4k), and the integration suite `tests/agent_loop.rs` (10k). In each case, related `Option`/`bool` fields that must change together, or that are only valid in certain combinations, are tracked separately and reconciled by runtime guards (`unreachable!`, `expect`, ad hoc `if`/`match` checks) instead of by a type that makes the invalid combination unrepresentable. `Turn::Assistant { attribution: Option<ResultAttribution> }` was one example: every reader had to remember to check `attribution.is_none()` to tell root speech from a delegated result. It was replaced with a dedicated `Turn::DelegatedResult` variant, and the compiler then flagged every site that needed to account for it.

## Decision

Four principles govern how Miso's domain state is modeled, in this order of application:

1. **Parse, don't validate.** Convert loosely-typed or external input into a type that can only hold valid values, once, at the boundary where it enters (deserialization, config load, provider wire events). Downstream code relies on the type instead of re-checking it.
2. **Make impossible states impossible.** Where two or more fields must agree or are only meaningful in combination, replace them with an enum or a type whose variants encode the valid combinations directly, rather than fields plus a guard.
3. **The type system enforces domain rules.** If a value exists, it is valid. A rule checked once at construction should not be re-checked by every caller.
4. **Component tests over unit or integration tests.** Drive a component through its public inputs and outputs only, faking just its external dependencies (provider, store, terminal, filesystem, clock). Assert on observable behavior — events emitted, frames rendered, records persisted, commands sent — never on private fields or `#[cfg(test)]`-only counters. Unit tests remain appropriate for pure parsers and value types, where the function itself is the public interface.

File size follows from these: a module that owns one state machine, expressed as one type, is naturally smaller than one carrying several loosely-related fields plus their guards. Splitting a file is a consequence of clarifying its types, not a goal on its own — a file over 500 lines (tests included) is a signal to look for an unencoded state machine, and 1000 lines is a hard limit. `scripts/check-file-size.sh` enforces it in `make lint`, so in CI: it fails a file over 1000 lines and warns over 500. Files over the limit when the rule was adopted (2026-11-15) are listed with their size in `scripts/file-size-allowlist`; a listed file may not grow, and the list only shrinks. (Amended 2026-11-15: this was a soft 800-production-line guideline enforced in review only; it let files grow past 3000 lines.)

Serde follows the same rule. An input (`Raw…`) struct is warranted when the wire format is frozen and differs from the domain shape, or when a cross-field rule cannot be derived. The frozen-wire-format reason no longer applies to sessions: miso is pre-v1 (0.1.0), and session format breaks are not migrated (each bumps the `miso-session-vN` tag, e.g. v2 after dd88d8d and v3 after 3570864), so older files are refused rather than mirrored, so input structs remain only where a cross-field rule cannot be derived, i.e. `RawSession`/`RawSessionRecord`; otherwise derive `Serialize`/`Deserialize` on the domain type directly. A domain type that carries invariants is not `Deserialize`: its input struct is, and a validating constructor (`TryFrom<Raw…>`) returns a typed error at the boundary. `Session` is the example: `RawSession` deserializes the stored shape, `Session::try_from(raw)` enforces the cross-turn rules, and the session store maps the typed error to `SessionStoreError::Validation`. Every `Session` transition then refuses the states those rules forbid, so nothing re-validates a trusted `Session` (the store does not validate on write; a `debug_assert!` catches a regressing transition in tests). Reject invalid input in tests by feeding invalid JSON or calling the transition, not by hand-building an invalid domain object.

## Consequences

New domain types shrink `validate()`-style functions and remove classes of `unreachable!`/`expect` guards, at the cost of more small types and more call sites touched per change (mitigated by the compiler flagging every one). Tests that currently assert on private fields will need rewriting against component boundaries before the types they poke can change shape; that rewrite is treated as a prerequisite step, not an afterthought, so behavior stays pinned throughout a refactor.
