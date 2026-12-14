# Unattended Decisions: Yolo Mode

## T2: `ls 2>&1` is not an unreadable command

- **Answer:** The yolo tests and docs use `echo $(date)` (command substitution) as the example of an unreadable command, in place of `ls 2>&1`. Yolo's behaviour is unchanged: what the lexer can't read is refused.
- **Why:** `src/agent/shell_segments.rs:4,178` already accepts the redirects `2>&1`, `>/dev/null` and `2>/dev/null`, so `ls 2>&1` is readable and Permitted under yolo. The plan and design examples were stale. T8 must use `$(…)`, subshells or heredocs as the unreadable examples.
- **Source:** Loop batch 1
