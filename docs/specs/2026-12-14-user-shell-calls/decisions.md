# Unattended Decisions

Decisions spec-loop took in the human's place. Review each in the PR.

## T3: design decision 8 names a "prose fallback" that does not exist

- **Answer:** A Recorded turn projects only through the native synthetic call/output path, which is the inline user Tool Item loop in `prompt_turns_with_limits`. No prose fallback was added.
- **Why:** `docs/specs/2026-07-22-file-reference-projections/design.md:629` says "there is no prose fallback", and neither `src/agent/projection.rs` nor `src/provider/responses_client.rs` has one. Inventing one would add scope beyond the design's intent.
- **Source:** Loop batch 1

## T5: Live Output for a User Shell Call needs `src/ui/views/tool_progress.rs`, which plan.json does not list

- **Answer:** T5 also owns `src/ui/views/tool_progress.rs`. `tool_progress_output` now iterates User Turn tool items as well: Running items whose kind is Shell. The signature and the Assistant path are unchanged. A test through `StreamSection::sync` asserts that the Live Output appears.
- **Why:** `tool_progress_output` read only Assistant items (`src/ui/views/tool_progress.rs:18-21`), and the production map comes from it (`src/ui/views/stream_section.rs:144`), so decision 13's Live Output never reached the screen. No listed file can fix this without duplicating the chunk decoding.
- **Source:** Loop batch 1
