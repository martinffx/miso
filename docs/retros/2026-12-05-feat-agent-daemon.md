# Retro: feat/agent-daemon (#79), 2026-12-05
Coverage: Claude sessions, 10 ranges (001–005 belong to the earlier PR #52 on the same branch name and were excluded); the extractor warned that detached-HEAD sessions may be missing, so coverage is incomplete; spec baseline available; 7 of 7 evidence subagents returned; 7 quotes verified, 0 discarded.

## Issues identified
1. Fixes and review rounds built coordination state for edge cases unreachable in this phase instead of returning a clean error (cause: unwritten-knowledge; evidence: session, f47041d; recurring: no)
2. After the earlier PR merged, the agent's push plan avoided rebasing onto main and needed two redirects (cause: unwritten-knowledge; evidence: session; recurring: no)
3. The rebase onto main dropped half of main's shown-question refusal test (cause: missing-check; evidence: 0d254c3; recurring: no)
4. The run was scoped to the first PR although the design called for four stacked PRs, because the plan contradicted the design (cause: spec-gap; evidence: session; recurring: no)
5. Tests used test-only hooks and counters, against the testing rules (cause: rule-ignored; evidence: 0bf5d1a; recurring: no)
6. Commits were batched while the human wanted one commit per task (cause: unwritten-knowledge; evidence: session; recurring: no)
7. Cancel changed behaviour the plan said to preserve, caught in review (cause: rule-ignored; evidence: 0f16383; recurring: no)
8. New stored Rejection variants shipped without a log test, caught in review (cause: rule-ignored; evidence: f47041d; recurring: no)

## Proposed fixes
1. .agent/skills/miso-development/references/anti-patterns.md: add handling a state that cannot occur yet as an anti-pattern; outside this repo: code-review treats a case reachable only in a later phase as implausible
2. .agent/skills/miso-development/references/workflow-and-release.md: add a Rebasing section for when the base moved
3. .agent/skills/miso-development/references/workflow-and-release.md: after a rebase, range-diff and re-check files main deleted or moved
4. outside this repo
5. none
6. outside this repo
7. none
8. none

## Applied fix
1. applied: .agent/skills/miso-development/references/anti-patterns.md, atelier skills/code-review/references/roles/verifier.md
2. applied: .agent/skills/miso-development/references/workflow-and-release.md
3. applied: .agent/skills/miso-development/references/workflow-and-release.md
4. applied: atelier skills/spec-plan/SKILL.md
5. declined
6. applied: atelier skills/spec-loop/SKILL.md
7. declined
8. declined
