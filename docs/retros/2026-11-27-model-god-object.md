# Retro: chore/model-god-object (#66), 2026-11-27
Coverage: git history of src/ui/realm/model.rs, docs/adr, docs/specs, .agent/skills/miso-development, scripts and PR reviews #26 #35 #38 #42 #49; session transcripts of earlier branches not read, so coverage is incomplete.

## Issues identified
1. Each feature spec added its state and messages to the Model to match the existing pattern, because brainstorming and planning justified new modules but never growth of an existing one (cause: misleading-text; evidence: bf44ea4, ac2a108, 9c45374, 883b4da; recurring: no)
2. Review judged each diff alone and deferred to the recorded exception, so cumulative growth was never flagged (cause: missing-check; evidence: session; recurring: no)
3. The UI checklists told agents to add a UiMsg variant handled by Model::update (cause: misleading-text; evidence: session; recurring: no)
4. Refactors moved state out halfway and it came back, with nothing naming Model growth as an anti-pattern (cause: unwritten-knowledge; evidence: c7e3216, 883b4da, d934f1a; recurring: no)
5. The architecture guide gave the Model ownership of controlled input and Model fields for layout (cause: misleading-text; evidence: session; recurring: no)
6. The file-size check allowed growth up to a stale recorded size and never forced the entry down after a shrink (cause: missing-check; evidence: session; recurring: no)

## Proposed fixes
1. outside this repo
2. outside this repo
3. .agent/skills/miso-development/references/ui-components.md: declare the Model frozen; no new fields, UiMsg variants or update arms
4. .agent/skills/miso-development/references/anti-patterns.md: add growing the root Model as an anti-pattern
5. docs/ui-architecture.md: mark the UiMsg-to-Model path as legacy and give controlled input to a store
6. scripts/check-file-size.sh: fail when an allowlisted file is under its recorded size until the entry is lowered

## Applied fix
1. applied: atelier skills/spec-brainstorm/SKILL.md, skills/spec-plan/SKILL.md, skills/atelier-orchestrator/SKILL.md
2. applied: atelier skills/code-review/references/personas.md, skills/code-review/references/roles/triage.md
3. applied: .agent/skills/miso-development/references/ui-components.md
4. applied: .agent/skills/miso-development/references/anti-patterns.md
5. applied: docs/ui-architecture.md
6. applied: scripts/check-file-size.sh
