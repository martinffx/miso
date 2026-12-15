# Unattended Decisions: Yolo Mode

## T2: `ls 2>&1` is not an unreadable command

- **Answer:** The yolo tests and docs use `echo $(date)` (command substitution) as the example of an unreadable command, in place of `ls 2>&1`. Yolo's behaviour is unchanged: what the lexer can't read is refused.
- **Why:** `src/agent/shell_segments.rs:4,178` already accepts the redirects `2>&1`, `>/dev/null` and `2>/dev/null`, so `ls 2>&1` is readable and Permitted under yolo. The plan and design examples were stale. T8 must use `$(…)`, subshells or heredocs as the unreadable examples.
- **Source:** Loop batch 1

## T6: the notice for a daemon from another build says yolo "may be" off

- **Answer:** When `--yolo` is set and the daemon is another build (`Standing::Other`), the notice ends "yolo may be off until then". A daemon that actually refuses `SetYolo(true)` replaces that with "yolo is off: the daemon refused it".
- **Why:** A daemon from another build can still accept `SetYolo`, so stating "is off" would be false. The plan's goal is that the user is never silently left without yolo, and the refusal error covers that case exactly (`src/ui/store/agent/remote.rs`, `yolo_refused`).
- **Source:** Loop batch 2

## Review round 1: the guard checks the program word under yolo; its other lexical limits are documented

- **Answer:** Under Yolo Mode a program word that is a path outside the workspace (`../other/deploy.sh`, `/usr/bin/git`) goes through the Permission Rules and prompts when none matches. The outside-workspace refusal tells the model to work within the workspace. ADR-0017, `docs/usage.md` and the glossary state that flag values, `sh -c '…'` scripts, a bare `cd` and symlinks are still not seen and run unprompted.
- **Why:** Review found that the refusal text invited rewrites the lexical guard cannot see, and that the docs promised more than the guard enforces. Closing every shape would need a denylist (rejected by ADR-0004/0005) or a sandbox.
- **Source:** Final review, decided by the user (revised by the user)

## Review round 1: `miso --yolo` on a new Session loses the another-build notice

- **Answer:** Leave it. Against a daemon from another build, `SetYolo(true)` on a root with no turns restarts its followers; the Client re-attaches and the Snapshot replaces the Client-local "/restart to update" notice.
- **Why:** Re-showing the notice after a re-attach would need a new handling path for a Low-impact case.
- **Source:** Final review, decided by the user

## Rebase on Auto Approval: yolo refusals do not go to the Decision Model

- **Answer:** With Yolo Mode and Auto Approval both on, yolo decides first: an unreadable or outside-workspace command is refused and never reviewed. Only a call yolo leaves waiting goes to the Decision Model. Recorded as ADR-0017 decision 7.
- **Why:** A refusal is the fail-closed answer for commands Miso cannot check; routing them to a model would let an unreadable command run.
- **Source:** Decided by the user after rebasing onto feat/automode

## Review round 2: decision 7 covers calls evaluated under Yolo Mode

- **Answer:** ADR-0017 decision 7 applies to calls evaluated while Yolo Mode is on. A call already waiting when Yolo Mode is turned on is rechecked (decision 6) and, if it still waits, is reviewed by the Decision Model like any other waiting call. No retroactive refusal; no code change.
- **Why:** Decision 6 (no retroactive denial) was already approved. Refusing waiting calls on toggle would add a new path in the review loop for an edge case no worse than Auto Approval without yolo.
- **Source:** Final review round 2 (Resolver, recommended option)

## After the final review: the yolo badge moves to the Mode Line

- **Answer:** The Mode Line shows `· yolo` beside `· auto`; the Status Bar no longer carries the badge. The Status Bar shows the model's own name without its provider path at every width, and drops the diff, input/output tokens, cached tokens, cost and branch in that order when narrow. This replaces the status bar badge in `design.md`.
- **Why:** The badge and the full Model ID pushed the usage off the Status Bar. The bar no longer names the provider; `/model` does.
- **Source:** Decided by the user
