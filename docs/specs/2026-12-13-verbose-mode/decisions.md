# Unattended Decisions

## T2: plan.json calls the render context "private to commit.rs"

- **Answer:** `RenderContext` is `pub(crate)` in `projection/commit.rs`.
- **Why:** `stream_section.rs`, `inspector.rs` and `agent_blocks.rs` call `render_session_cached`, which takes it; a private type cannot cross that boundary. Stale plan detail, no contract change.

## T2: tool_progress tests asserted live output in a running child's Agent Block tail

- **Answer:** The two tests in `src/ui/views/tool_progress.rs` now assert the output in the root and the inspector, and its absence from the child block.
- **Why:** The user chose a Quiet Agent Block tail (recent call headers) during planning; the old assertion encoded the previous tail. No assertion was dropped.

## T3: plan.json says UiStore::flush_stable calls commit first

- **Answer:** `StreamSection::flush_stable` takes `&SyncInputs` and re-measures itself before flushing.
- **Why:** Equivalent guarantee, and calling commit would leave render helpers dead in non-test builds (clippy -D warnings).
