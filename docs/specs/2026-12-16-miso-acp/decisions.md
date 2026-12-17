# Unattended Decisions

Contradictions the unattended run settled without asking. Each stays within the approved design.

## T1: the ACP SDK makes every JSON object in Miso keep insertion order

`agent-client-protocol` and its schema crate require `serde_json` with `preserve_order` and `raw_value`, and Cargo turns these on for the whole binary. Keys used to be sorted, and `serde_json::Value` is now larger.

- **Answer:** Keep the pinned SDK. Sort the keys of a skill call's stored arguments, whose text is sent to the Provider. Box the approval in `ToolGate` and the message in `Signal::Gate`, which Clippy now finds too large. Accept the new order everywhere else: tool schemas, the skill list and tool outputs change once and then stay the same on every run, so the first call after upgrading misses the prompt cache. When arguments break several schema rules, a different one may be reported first.
- **Why:** Neither crate can be built without the features, and every SDK release since 0.15.0 has them. No `HashMap` is turned into JSON, so nothing varies between runs. Existing logs keep their stored bytes. `mixed_skill_preparation_preserves_order_and_repeated_invocations` failed until the skill arguments were sorted. Boxing follows the shell sandbox decision for `ShellApproval.justification`.
- **Source:** Loop batch 1
