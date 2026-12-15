# Unattended Decisions

Decisions adopted by the Resolver during `/spec-loop` execution. Review each in the PR.

## T1: Missing test/delegation files (`tool_item/tests.rs`, `tool_lifecycle.rs`, `tests/tool_approvals.rs`)

- **Answer:** Add `src/agent/types/tool_item/tests.rs`, `src/agent/types/tool_lifecycle.rs`, and `src/agent/types/tests/tool_approvals.rs` to T1's owned files. Update the 5 `ToolItemLifecycle::AwaitingApproval(gate())` tuple-variant constructors in `tool_item/tests.rs` to the new struct variant; delegate `review`, `begin_review`, and `escalate_review` through `ToolLifecycle` in `tool_lifecycle.rs` (matching `prepared`/`approved`/`started` rather than bypassing `ToolLifecycle` by matching `ToolLifecycle::Exec` directly); place `Session`-level T1 tests (including `#[cfg(feature = "daemon")]` `is_executing()` tests) in `src/agent/types/tests/tool_approvals.rs`. Keep `#[serde(flatten)]` on `gate: ToolGate` and leave `common_tool_tests.rs:227` and `src/session_store/fixtures/` untouched.
- **Why:** `src/agent/types/tool_item/tests.rs:45,80,101,109,128` fails to compile without updating the variant constructors; `ToolLifecycle` (`src/agent/types/tool_lifecycle.rs:68-179`) encapsulates `Exec` vs `Question` for every lifecycle method; `src/agent/types/tests/tool_approvals.rs` is the existing test module for `Session::awaiting_approvals` and `executing.rs` is gated on `#[cfg(feature = "daemon")]` (`src/agent/types.rs:16`); `serde_derive` preserves exact externally-tagged + flattened JSON compatibility.
- **Source:** Loop batch 1

## T3: Missing test files and `ConfigPrompt` Permissions-tab ordering

- **Answer:** Add `src/config/tests/config_state.rs`, `src/config/tests/startup.rs`, `src/config/tests/editing.rs`, `src/config/tests/loading.rs`, `src/ui/store/agent/remote/tests.rs`, and `src/ui/realm/components/config_prompt/tests.rs` to T3's owned files. Place `auto approval` then `decision model` at the bottom of `TabKey::Permissions` (after `ReadRoots`) inside `src/ui/realm/components/config_prompt.rs` without splitting out a new helper file (stays under 1000 lines), updating `a_blank_read_root_is_refused` in `config_prompt/tests.rs:404` from `down(&mut rig, 2)` to `down(&mut rig, 1)` (it previously relied on highlight clamping at the last row). Leave `default_config_toml()` and `limits_and_defaults.rs` unchanged; warn once and coerce `Config.auto_approval = false` in `TryFrom<RawConfig> for Config` when `decision_model` is `None`, while keeping `SavedDefaults::from_file` reading the file's raw `auto_approval` bool. **Superseded:** `Config` no longer holds `decision_model` or `auto_approval`. The warning ran before tracing was initialised, so nobody saw it; `resolve_initial_auto_approval` now returns the error "auto_approval disabled: set decision_model", which the Host publishes at root start and on `/clear`.
- **Why:** Repo-wide search confirms those 6 files are the only unowned files with non-wildcard `Config`/`SavedDefaults` literals (`config_state.rs:72`, `startup.rs:5`, `remote/tests.rs:167-178`), exhaustive `Setting` match (`editing.rs:132`), or existing test suites for T3 (`loading.rs`, `config_prompt/tests.rs`). Placing the new fields after `ReadRoots` keeps `ShellRules`/`ReadRoots` directly under the `Permissions` tab's restart note (`config_prompt.rs:399-401`) and keeps `config_prompt.rs` (~910 lines) under the 1000-line limit.
- **Source:** Loop batch 1

## T6: Remove satisfied temporary `expect` lints in `auto_approval.rs`, `reviews.rs`, and `session_deciders.rs`

- **Answer:** Add `src/agent/auto_approval.rs`, `src/agent/auto_approval/reviews.rs`, and `src/agent/types/session_deciders.rs` to T6's owned files and remove all 20 temporary `#[cfg_attr(not(test), expect(dead_code, ...))]` / `#[expect(unused_imports, ...)]` attributes that T6's wiring into `agent_loop` and `review_outcomes` now satisfies (`auto_approval.rs`: 10 attributes; `auto_approval/reviews.rs`: 9 attributes; `session_deciders.rs`: 1 attribute on `Session::set_auto_approval`).
- **Why:** Wiring `Reviews`, `ReviewResolver`, `Ruling`, and `Session::set_auto_approval` into non-test builds triggers `unfulfilled_lint_expectations` under `make lint` (`clippy -D warnings`) on both default and `--no-default-features` builds.
- **Source:** Loop batch 2

## T7: Exhaustive `Action` match in `src/ui/store/agent/replies.rs`

- **Answer:** Add `src/ui/store/agent/replies.rs` to T7's owned files with only the minimal compile fix in `outcome_bearing` (`replies.rs:70-84`): add `| Action::SetAutoApproval(_)` to the `=> false` arm (lines 77–82). Keep UI refusal watching and notice display (`Watched`, `Settled`, `steps.rs`) in T9.
- **Why:** `outcome_bearing` (`src/ui/store/agent/replies.rs:70-84`) matches `Action` exhaustively without a wildcard, so adding `Action::SetAutoApproval(bool)` fails to compile without updating it; `send_request` (`replies.rs:161-167`) already falls back via `_ => Watched::Nothing`.
- **Source:** Loop batch 2

## T7 (part 2): Split T7 loop tests into `tests/auto_approval_actions.rs`

- **Answer:** Add `src/agent/agent_loop/tests.rs` (modify: declare `mod auto_approval_actions;`) and `src/agent/agent_loop/tests/auto_approval_actions.rs` (create) to T7's owned files. Keep `AutoFixture` and shared helpers in `src/agent/agent_loop/tests/auto_approval.rs` (976 lines, staying <= 1000) with `pub(super)` visibility (including all `FixtureOptions` fields) and put the 4 `SetAutoApproval` loop tests in `src/agent/agent_loop/tests/auto_approval_actions.rs`.
- **Why:** `src/agent/agent_loop/tests/auto_approval.rs` is 976 lines (`scripts/check-file-size.sh` hard limit 1000), so adding 4 loop tests directly would break `make lint`. Sibling flat modules under `src/agent/agent_loop/tests/` sharing `pub(super)` helpers match `tests/request_replies.rs` / `tests/refusals.rs`.
- **Source:** Loop batch 2

## T8: `ChildAutoApproval` on `CoordinatorConfig` and 7 `CoordinatorConfig` caller sites

- **Answer:** Add `ChildAutoApproval` (non-generic receiver-side handle) to `CoordinatorConfig` next to `shell_rules`, rebuild `AutoApproval<Arc<P>>` inside `launch` (`src/agent/subagents.rs`) from the coordinator's existing `resolve` closure, and update the 7 unowned `CoordinatorConfig` struct literals (`src/agent/tools/subagent.rs`, `src/agent/subagents/tests.rs`, `src/agent/agent_loop/harness.rs`, and the 4 `src/agent/agent_loop/root_subagent_tests/*.rs` files) with `auto_approval: None`. Add `ToggleWatch` and `on_toggle_changed` in `review_outcomes.rs`, handling both toggle-off (escalate `"auto approval turned off"` + abort via `Reviews::sync`) and toggle-on (`begin_reviews` + `reviews.sync` for waiting `Manual` calls since `SessionKind::Delegated` has no `auto_approval` field to move `Same`).
- **Why:** `CoordinatorConfig` (`src/agent/subagents.rs:188-198`) has 7 `pub` fields with no `Default` and is consumed immediately into `tokio::spawn(coordinate(...))`, while `AutoApproval<P>` is generic over `P` because `Provider::stream` uses RPITIT. Rebuilding `AutoApproval<Arc<P>>` in `launch` preserves `design.md`'s `CoordinatorConfig` contract without reopening T5/T6.
- **Source:** Loop batch 2

## T9: Split step tests into `auto_approval_tests.rs` and update `ApprovalCall` test helpers

- **Answer:** Create `src/ui/realm/steps/auto_approval_tests.rs` (declared in `src/ui/realm/steps.rs`) for T9's step tests instead of appending to `src/ui/realm/steps/apply_tests.rs`. Update the mechanical `ApprovalCall` struct-literal test helpers in `src/ui/realm/interrupt/tests.rs` (`escalation_reason: None`) and `src/ui/realm/components/permission_prompt/tests.rs`.
- **Why:** `src/ui/realm/steps/apply_tests.rs` is already 989 lines, right under the 1000-line hard limit (`scripts/check-file-size.sh`), so adding the auto-approval step tests there would break `make lint`. `ApprovalCall` gained `escalation_reason: Option<ReviewReason>` in T9, requiring the mechanical test-helper updates.
- **Source:** Loop batch 3

## Post-rebase (`3d17c2db`): Turn-less root follower updates use `restart_followers()`

- **Answer:** During the rebase onto `main` (`3d17c2db`), `Update::Unlogged` (previously added in `197aa56d` to broadcast unlogged `SessionEvent`s on turnless roots) was superseded by `main`'s `76052c0f`, in which `LiveSession::append` calls `restart_followers()` on turnless durable changes so followers receive `Update::Closed` and re-attach for a fresh `Snapshot`. Keep the two turnless-root daemon server tests (`turnless_root_toggles_auto_approval_live_for_attached_followers` and `turnless_clear_with_saved_auto_approval_and_clearing_decision_model_updates_followers`) in `src/daemon/server/tests/following.rs` adapted to the `Update::Closed` + `attach_snapshot` flow.
- **Why:** Reusing `main`'s `restart_followers()` mechanism avoids adding a second protocol `Update` variant (`Update::Unlogged`) while still preserving live coverage for `Action::SetAutoApproval` and `/config` `decision_model` clear on turnless roots.
- **Source:** Rebase onto `main` (`3d17c2db`)
