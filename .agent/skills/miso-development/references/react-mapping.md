# React mapping

The React-to-miso table is section 3 of `docs/ui-architecture.md`; read it there. ADR-0014 holds the decision. Agent-only notes:

- Reach for it when a React idiom is the natural way to say what you want, then name the miso piece: `Props` (O(1) selector), `State` (one owner), `update`, `Component::set_props` (skips `update` when `Same`), a `SessionDelta`-guarded effect in `Model::update`, a draw report (target, ADR-0014, T16-T22).
- Do not import React ideas that do not exist here: no virtual-DOM diff, no hook-order rules, no mount lifecycle, no store (ADR-0013).
- The Composer is the uncontrolled-input exemption.
