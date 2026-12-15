# Unattended Decisions

Decisions spec-loop took in the human's place. Review each in the PR.

## T2: a test expects the Agent Row beside a prompt on an 8-row terminal, but the design sizes the prompt first

- **Answer:** The layout rule stays: the prompt is sized before the agent list, which may get no rows. In
  `src/ui/realm/run/tests/child_inspector.rs` (not in T2's file list), the 40x8 assertion now checks that the
  Mode Line stays below the prompt. The test also checks that the Agent Row shows at 24 rows, and that it
  returns once the prompt is answered. The layout unit test that pinned the old "at most half" prompt cap is
  replaced by one that pins the new order.
- **Why:** `measure()` already gives the list no rows at this size in main's view
  (`the_prompt_is_placed_before_the_agent_rows_in_a_short_terminal`), and `design.md` Architecture > UI > Layout
  asks for the same order here. The half cap is the bug `miso-bcxj` reports. The assertion first checked the
  Mode Line, and changed only when the rows moved below it.
- **Source:** Loop batch 1
