# Unattended Decisions: Yolo Mode

## T2: `ls 2>&1` is not an unreadable command

- **Answer:** The yolo tests and docs use `echo $(date)` (command substitution) as the example of an unreadable command, in place of `ls 2>&1`. Yolo's behaviour is unchanged: what the lexer can't read is refused.
- **Why:** `src/agent/shell_segments.rs:4,178` already accepts the redirects `2>&1`, `>/dev/null` and `2>/dev/null`, so `ls 2>&1` is readable and Permitted under yolo. The plan and design examples were stale. T8 must use `$(…)`, subshells or heredocs as the unreadable examples.
- **Source:** Loop batch 1

## T6: the notice for a daemon from another build says yolo "may be" off

- **Answer:** When `--yolo` is set and the daemon is another build (`Standing::Other`), the notice ends "yolo may be off until then". A daemon that actually refuses `SetYolo(true)` replaces that with "yolo is off: the daemon refused it".
- **Why:** A daemon from another build can still accept `SetYolo`, so stating "is off" would be false. The plan's goal is that the user is never silently left without yolo, and the refusal error covers that case exactly (`src/ui/store/agent/remote.rs`, `yolo_refused`).
- **Source:** Loop batch 2
