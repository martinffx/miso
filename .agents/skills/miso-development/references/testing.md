# Testing

Rules (ADR-0003): test at the edges, test behaviour, fake only external dependencies (provider, store, terminal, filesystem, clock), assert on events, frames, records and commands. Never assert on private fields, and never on counters that exist only under `cfg(test)`.

## By layer

| Layer | How | Where |
| --- | --- | --- |
| View, Component | Inject stores (`test_support::detached` (a `Remote` over a `FakeConnection`), `Shared<UiStore>`) and a frozen clock, draw into a ratatui test buffer, assert on text; keys in, store state and commands out | Inline tests in `crates/ui/views/src/*.rs` and `crates/ui/components/src/*.rs` |
| Store, Memo | its actions reach or fail to reach the Daemon connection (`FakeConnection`, `ActionReceiver`); `pin_root` and `select`; `Memo` recomputes on changed deps only | `crates/ui/store/src/agent.rs`, `crates/ui/components/src/memo.rs` |
| Frame step | The steps `Rig` (`crates/ui/app/src/realm/steps/apply_tests.rs`, `hold_tests.rs`): UI tests run over a `Remote` and a `FakeConnection`: a test publish arrives as one Snapshot (it rebuilds the slices), while `live_change` and `stream` deliver incremental updates that keep the identity of untouched slices; assert through selectors and commands sent | `crates/ui/app/src/realm/steps/` |
| Key, prompt | View tests over their stores (see View) | `crates/ui/views/src/` |
| Cross-component wiring | `UiHarness` (`new`, `with_terminal`, `with_clock`, `send`, `key`, `key_with_modifiers`, `root`, `frame`); assert on `FakeTerminal.inserted`, the Composer, focus and commands sent. Test a step, a View or a store at its own level, not here | `crates/ui/app/src/realm/run/tests/harness.rs` |
| Agent loop (in crate) | `LoopHarness` with scripted providers and tools | `crates/agent/loop/src/agent_loop/harness.rs`; `*_tests.rs` beside `agent_loop.rs` |
| Agent loop (integration, in crate) | Scripted-provider harness: `ScriptedProvider` fed a `StreamScript` queue, `agent_task`, `wait_for_published` (waits on a Replica folded from the loop's Feed), `flush_store` | `crates/agent/loop/src/agent_loop/tests/integration.rs` and `crates/agent/loop/src/agent_loop/tests/integration/` (`common.rs` holds helpers; one file per behaviour such as `approvals.rs`, `steering.rs`, `persistence.rs`) |
| Provider | Wire events against a mock HTTP server (wiremock style, see `OpenAiProvider::for_api_key_at` in `src/app.rs` tests) | `crates/provider/http/src/openai/tests.rs`, `crates/provider/http/src/responses_client/tests.rs` |
| Tool and permissions | Drive `trait Tool` (`crates/core/src/tool/protocol.rs`) through the scheduler; shell rules as pure functions | `crates/agent/tools/src/tool/scheduler/registered_tests.rs`, `crates/core/src/shell_permissions.rs` |
| Store | Write then read round trip, plus golden fixtures | `crates/agent/session/src/session_store/tests.rs`, `crates/agent/session/src/session_store/golden_tests.rs`, `crates/agent/session/src/session_store/fixtures/` |
| Auth | Fake OAuth endpoints | `crates/provider/http/src/auth/tests.rs`, `crates/provider/http/src/auth/openai_oauth/tests.rs` |
| Config | Parse from TOML strings | `crates/core/src/config/tests.rs` |

## Checklist

1. Choose the highest layer that can fail for the behaviour you changed; drive it through public inputs.
2. Write the failing test first; watch it fail for the right reason.
3. For a Session-driven step, add the "unrelated publish does not rerun it" case.
4. For a draw, add "draw twice gives the same buffer".
5. For an unguarded step risk, a harness test is the guard; a code comment is not.
6. Use `crates/agent/loop/src/agent_loop/tests/integration/` helpers rather than new providers when you can; add a `StreamScript` variant only for a genuinely new stream shape.
7. While iterating, run the focused tests for the modules you changed (`cargo test --locked -p miso-core <path>`, or `cargo test --locked --lib <module::path>` for `src/`); run `make lint` then `make test` once before finishing a batch or PR.
