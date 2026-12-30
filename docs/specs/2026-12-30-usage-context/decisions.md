## T4: Provider Call fixture missing from the task paths

- **Answer:** Update the `streaming_call` fixture in `crates/agent/loop/src/agent_loop/tests.rs` to supply the requested model and a measured empty projection to `ProviderCall::start`. Keep all assertions.
- **Why:** The fixture directly called `start` with a bare Model ID. T4 pairs the Model ID with a Context Estimate for every call. The Agent loop tests exercise the fixture with the revised signature.
- **Source:** `feat/usage-context`, batch 1, T4 Resolver.

## T3: Skill listing key order differs between test builds

- **Answer:** Serialize the expected Skill listing with `serde_json::json!` in the same field order as `SkillTool::new`. Keep the rendered content and byte-count assertions.
- **Why:** The ACP dependencies enable `serde_json/preserve_order` in the workspace. The Agent alone sorts keys, so the fixed JSON string failed the workspace check.
- **Source:** `feat/usage-context`, batch 1, workspace test gate and T3 Resolver.
