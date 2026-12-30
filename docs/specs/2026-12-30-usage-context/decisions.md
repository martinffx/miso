## T4: Provider Call fixture missing from the task paths

- **Answer:** Update the `streaming_call` fixture in `crates/agent/loop/src/agent_loop/tests.rs` to supply the requested model and a measured empty projection to `ProviderCall::start`. Keep all assertions.
- **Why:** The fixture directly called `start` with a bare Model ID. T4 pairs the Model ID with a Context Estimate for every call. The Agent loop tests exercise the fixture with the revised signature.
- **Source:** `feat/usage-context`, batch 1, T4 Resolver.
