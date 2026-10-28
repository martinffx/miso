# Anti-patterns

Each item names the rule it breaks. Fuller explanations: `docs/ui-architecture.md` section 4, ADR-0003, ADR-0014.

## UI

- **Mirroring a Session slice into a Model field and also passing it as props.** Breaks one owner per piece of state. Select it instead.
- **A draw that changes State** (`view()` recording the prompt's arming/drawn state and `ScrollList`'s seen/scroll, miso-tksp). Return a report, apply it in `update` via `UiMsg::Drawn`.
- **An unguarded effect in `on_session_changed`.** Guard with a `SessionDelta` slice and add a harness test.
- **A selector that walks the transcript.** Selectors stay O(1); do the walk in `update` when props changed.
- **A memo that changes output.** Memos are keyed and dropped in `update`.
- **A clock read in a draw.** Pass the fact (such as `exit_armed`) as a prop.
- **A third writer next to `update` and `sync_transcript`.**
- **A redraw flag, a store, or `UiMsg::<Component>(Msg)` wrappers.** Rejected in ADR-0013 and ADR-0014.
- **A non-idempotent user-event handler.** `AgentInspector` also receives user events.

## Layers

- **The UI importing a provider, or the Agent importing the UI.**
- **The UI writing the Session.** Send a `Command`.
- **Server-held conversation state in a provider.** ADR-0010 requires stateless calls.

## Types and tests

- **Re-validating input downstream** instead of parsing once at the boundary (`RawSession` to `Session::try_from`).
- **Correlated `Option` or `bool` fields** where an enum would carry the rule.
- **Asserting on private fields or `cfg(test)`-only counters.** Assert on frames, events, records and commands.
- **Splitting a file only because it is long.** About 800 production lines is a prompt to look for an unencoded state machine.

## Process

- **Defining a term outside its owning `CONTEXT.md`, or putting implementation detail in one.**
- **Writing an ADR for a reversible, unsurprising choice.**
- **Using markdown TODO lists** instead of `bd`.
