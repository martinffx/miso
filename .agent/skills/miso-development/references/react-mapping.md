# React mapping

The React-to-miso table is section 3 of `docs/ui-architecture.md`; read it there. ADR-0014 holds the decision. The mapping is truthful: components own local state, shared state lives in stores, `Memo` is `useMemo`, and named frame steps stand where effects would.

- Reach for it when a React idiom is the natural way to say what you want, then name the miso piece: a Selector (props), a component's own field (`useState`), the UI Store reducer (`useReducer`), `Memo` (`useMemo`), a named step with a cursor in `observe_session` (`useEffect`).
- Do not import React ideas that do not exist here: no virtual-DOM diff, no hook-order rules, no mount lifecycle, no `use_effect` primitive, no generic `Store<S, A>` or subscriptions.
- The Composer is the uncontrolled-input case.
