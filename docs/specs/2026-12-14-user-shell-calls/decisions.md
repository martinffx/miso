# Unattended Decisions

Decisions spec-loop took in the human's place. Review each in the PR.

## T3: design decision 8 names a "prose fallback" that does not exist

- **Answer:** A Recorded turn projects only through the native synthetic call/output path, which is the inline user Tool Item loop in `prompt_turns_with_limits`. No prose fallback was added.
- **Why:** `docs/specs/2026-07-22-file-reference-projections/design.md:629` says "there is no prose fallback", and neither `src/agent/projection.rs` nor `src/provider/responses_client.rs` has one. Inventing one would add scope beyond the design's intent.
- **Source:** Loop batch 1
