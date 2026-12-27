## T1: Dispatch plan actions through the Provider Call

- **Answer:** Wire the tool through the crate roots. Queue eligible plan calls in start order and let the Agent apply them through Active Choice before turn settlement. Place the handler under agent_loop/plan.rs.
- **Why:** Tool assembly sees only the draft (tool_call_assembly.rs:193–201). The loop owns Active Choice (agent_loop.rs:619–623, active_choice.rs:141–155) and the Provider Call settles turns (provider_call.rs:356–398).
- **Source:** Loop batch 1
