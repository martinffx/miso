# Testing

Rules (ADR-0003): test at the edges, test behaviour, fake only external dependencies (provider, store, terminal, filesystem, clock), assert on events, frames, records and commands. Never assert on private fields, and never on counters that exist only under `cfg(test)`.

## By layer

| Layer | How | Where |
| --- | --- | --- |
| View | Props in, buffer text out via `row_text` over `View`; also assert `Component::set_props` returns `false` for equal props | `row_text` in `src/ui/realm/model/tests.rs`; view tests inline in `src/ui/views/*.rs` (see `checklist.rs`, `mode_line.rs`) |
| UI effect, key, prompt | `UiHarness` (`new`, `with_terminal`, `with_clock`, `send`, `key`, `key_with_modifiers`, `root`, `frame`); publish a Session with `Model::update_published`, assert on `FakeTerminal.inserted` (lines committed to scrollback), the Composer, focus and commands sent | `src/ui/realm/model/tests.rs` |
| Port | Real `watch` channel | `src/ui/component/watch_port.rs` |
| Agent loop (in crate) | `LoopHarness` with scripted providers and tools | `src/agent/loop_task/harness.rs`; `*_tests.rs` beside `loop_task.rs` |
| Agent loop (integration) | Scripted-provider harness: `ScriptedProvider` fed a `StreamScript` queue, `agent_task`, `wait_for_published`, `flush_store` | `tests/agent_loop.rs` and `tests/agent_loop/` (`common.rs` holds helpers; one file per behaviour such as `approvals.rs`, `steering.rs`, `persistence.rs`) |
| Provider | Wire events against a mock HTTP server (wiremock style, see `OpenAiProvider::for_api_key_at` in `src/app.rs` tests) | `src/provider/openai/tests.rs`, `src/provider/responses_client/tests.rs` |
| Tool and permissions | Drive `trait Tool` (`src/tool/protocol.rs`) through the scheduler; shell rules as pure functions | `src/tool/scheduler/registered_tests.rs`, `src/agent/shell_permissions.rs` |
| Store | Write then read round trip, plus golden fixtures | `src/session_store/tests.rs`, `src/session_store/golden_tests.rs`, `src/session_store/fixtures/` |
| Auth | Fake OAuth endpoints | `src/auth/tests.rs`, `src/auth/openai_oauth/tests.rs` |
| Config | Parse from TOML strings | `src/config/tests.rs` |

## Checklist

1. Choose the highest layer that can fail for the behaviour you changed; drive it through public inputs.
2. Write the failing test first; watch it fail for the right reason.
3. For a Session-driven effect, add the "unrelated publish does not rerun it" case.
4. For a draw, add "draw twice gives the same buffer".
5. For an unguarded effect risk, a harness test is the guard; a code comment is not.
6. Use `tests/agent_loop/` helpers rather than new providers when you can; add a `StreamScript` variant only for a genuinely new stream shape.
7. Run `make lint` then `make test`.
