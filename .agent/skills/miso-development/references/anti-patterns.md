# Anti-patterns

Each item names the rule it breaks. Fuller explanations: `docs/ui-architecture.md` section 4, ADR-0003, ADR-0014.

## UI

- **Mirroring a Session slice into a Model field and also selecting it in a component.** Breaks one owner per piece of state. Select it instead.
- **Adding state, a `UiMsg` variant or a handler to the Runtime.** Each addition looks small; together they made the old `model.rs` a god object. Keep the state in the component that reads it, or in a store when others read it too (see "The Runtime holds no UI state" in ui-components.md).
- **A draw that writes anything but its own clamped state** (the miso-tksp class: dispatching to a store or arming another component from `view`). Keep the fact in the component that owns it.
- **An unguarded Session step.** Give it a predicate in `src/ui/realm/steps.rs` and a harness test.
- **Comparing a reset key with `Same`.** The session id and the todo list compare with `PartialEq`.
- **A selector that walks the transcript.** Selectors stay O(1); put the walk in a `Memo` keyed on the slice.
- **Storing what a Session already says.** Derive the turn summary and the Screen; store only history.
- **A clock read in a draw other than through the `Clock`.**
- **A generic `Store<S, A>`, subscriptions, a `use_effect` primitive, or `UiMsg::<Component>(Msg)` wrappers.** Rejected in ADR-0013 and ADR-0014.
- **A non-idempotent user-event handler.**

## Layers

- **The UI importing a provider, or the Agent importing the UI.**
- **The UI writing the Session.** Send a `Command`.
- **Server-held conversation state in a provider.** ADR-0010 requires stateless calls. The one exception is the Claude Process (ADR-0019), and only as a cache: compare it with the whole Prompt Projection on every call, replay when in doubt, keep nothing in it that the Session lacks, and a review never uses the Session's process. Do not extend it to another provider.

## Types and tests

- **Re-validating input downstream** instead of parsing once at the boundary (`RawSession` to `Session::try_from`).
- **Correlated `Option` or `bool` fields** where an enum would carry the rule.
- **Asserting on private fields or `cfg(test)`-only counters.** Assert on frames, events, records and commands.
- **Handling a state that cannot occur yet.** When a case is reachable only in a later phase, return a clean error; don't add coordination state, indexes or watches for it. Review findings about such cases are not blocking.
- **Splitting a file only because it is long.** Over 500 lines is a prompt to look for an unencoded state machine; 1000 is the hard limit `make lint` enforces.

## Process

- **Defining a term outside its owning `CONTEXT.md`, or putting implementation detail in one.**
- **Writing an ADR for a reversible, unsurprising choice.**
- **Using markdown TODO lists** instead of `bd`.
