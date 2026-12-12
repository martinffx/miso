# Unattended Decisions

Decisions adopted by the Resolver during `/spec-loop` execution. Review each in the PR.

## T1: Missing test/delegation files (`tool_item/tests.rs`, `tool_lifecycle.rs`, `tests/tool_approvals.rs`)

- **Answer:** Add `src/agent/types/tool_item/tests.rs`, `src/agent/types/tool_lifecycle.rs`, and `src/agent/types/tests/tool_approvals.rs` to T1's owned files. Update the 5 `ToolItemLifecycle::AwaitingApproval(gate())` tuple-variant constructors in `tool_item/tests.rs` to the new struct variant; delegate `review`, `begin_review`, and `escalate_review` through `ToolLifecycle` in `tool_lifecycle.rs` (matching `prepared`/`approved`/`started` rather than bypassing `ToolLifecycle` by matching `ToolLifecycle::Exec` directly); place `Session`-level T1 tests (including `#[cfg(feature = "daemon")]` `is_executing()` tests) in `src/agent/types/tests/tool_approvals.rs`. Keep `#[serde(flatten)]` on `gate: ToolGate` and leave `common_tool_tests.rs:227` and `src/session_store/fixtures/` untouched.
- **Why:** `src/agent/types/tool_item/tests.rs:45,80,101,109,128` fails to compile without updating the variant constructors; `ToolLifecycle` (`src/agent/types/tool_lifecycle.rs:68-179`) encapsulates `Exec` vs `Question` for every lifecycle method; `src/agent/types/tests/tool_approvals.rs` is the existing test module for `Session::awaiting_approvals` and `executing.rs` is gated on `#[cfg(feature = "daemon")]` (`src/agent/types.rs:16`); `serde_derive` preserves exact externally-tagged + flattened JSON compatibility.
- **Source:** Loop batch 1
