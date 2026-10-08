# Composer History

## Problem

The user often wants to send, or lightly edit, something they already typed in this Miso run: a prompt that needs one more word, a command they ran a minute ago. Today the only way is to retype it. Up and Down only move the cursor inside the draft, and nothing remembers earlier input.

This spec adds in-memory recall of earlier Composer submissions. It is a follow-up that the Composer Submission design ([2026-09-29-composer-submission](../2026-09-29-composer-submission/design.md)) deferred, and it builds on that flow: a submission is sent raw, and a correlated Agent result says whether it was accepted.

## Scope

**In scope**

- Record the exact text of each accepted Composer submission.
- Up and Down recall earlier entries, edge-triggered at the first and last line of the draft.
- Return the unsent draft when Down passes the newest entry.
- Keep the history for the whole Miso run, across `/clear`.

**Out of scope**

- Persistence of any kind: no file, no storage format, no per-project or per-Session list. A restart empties the history.
- Ctrl+R reverse search.
- Recording picker-run built-ins, failed submissions or restored drafts.
- Showing or managing the list (no history viewer, no delete).

## User Stories

**US-1: Recall an earlier input — must.** Given at least one accepted submission, when the cursor is on the first line of the Composer and the user presses Up, the Composer shows the most recent entry. Each further Up at the first line shows the next older one. At the oldest entry, Up does nothing.

**US-2: Return to the draft — must.** Given the user is browsing history, when they press Down on the last line, the Composer shows the next newer entry. Passing the newest entry puts back the draft they had before the first Up, which may be empty.

**US-3: Record only what was accepted — must.** Given a Composer Enter, the text is recorded when, and only when, the Agent accepts it, whether it became a User Turn or ran as a built-in the user typed. A rejected or failed submission, a built-in run from the Command Picker, and text restored after a failure are not recorded. Recording the same text as the newest entry again changes nothing.

**US-4: Keep existing keys — must.** On an empty Composer that is not browsing, Down still opens the Agents picker (when child runs exist). Up and Down still move the cursor inside a multi-line draft until the cursor reaches the first or last line.

**US-5: History survives `/clear` — should.** Given `/clear` starts a fresh Session, the entries are still recallable.

## Constraints and Domain Language

- **Composer history** is an ordered list of Composer submission texts kept by the UI for the current Miso run. It is not a Session Turn, a Prompt Projection item or a Session Record, and it is not derived from the Session. Turns cannot rebuild it: built-ins create no Turn, and User Turn preparation rewrites Skill and `@path` input.
- A **Composer draft** is editable UI input (existing term). Recalling an entry replaces the draft; the draft is kept aside only while browsing.
- Follow [ADR-0003](../../adr/0003-type-driven-simplification-and-file-size.md): the "browsing" state carries the stashed draft and the index in one value, so they cannot disagree. Test through public inputs and outputs (keys in, Composer text and outbound commands out).
- The cursor position in the Composer is a best-effort hint (`Option<usize>`), because the underlying text widget does not expose one. Recall must be safe when it is unknown: for a single-line draft the cursor is trivially on both edges; for a multi-line draft with an unknown cursor, Up and Down do not recall.
- No Agent traffic, no protocol change, no Session or storage schema change.

## Current Code and Research

| Concern | Existing solution | Decision | Current requirement |
|---|---|---|---|
| Up/Down keys | `key_to_action` in `components/composer.rs` maps them (and Ctrl+P / Ctrl+N) to `Move(Up/Down)` on the text widget | modify | Detect the edge and report an intent instead of moving |
| Edge detection | `move_cursor_vertically` in `components/composer/cursor.rs` returns `None` when no row exists in that direction; `update_cursor_hint` already relies on that | reuse | `None` means the cursor is on the first or last line |
| Down on empty Composer | `Composer::on` returns `UiMsg::OpenPicker(Agents)` | modify | Model decides between history and Agents |
| Replacing Composer text | `Model::set_composer_edit(text, cursor)` (used by the slash preview) | reuse | Show a recalled entry or the draft |
| Knowing a submission was accepted | `finish_accepted_submission` in `ui/realm/model.rs`; `AwaitingSubmission.source` is `SubmissionSource::Composer { draft }` or `Picker` | reuse | Record `draft` for `Composer`, ignore `Picker` and failures |
| Text change hook | `Model::composer_changed` runs after every Composer edit | reuse | Detach a recalled entry once the user edits it |
| Input size | `input_limits::MAX_USER_INPUT_CHARS` bounds one input (32,000 chars) | reuse | An entry is already bounded; only the entry count needs a cap |
| Session changes | `/clear` replaces the Session; the UI `Model` outlives it | reuse | The Model, not the Session, owns the list |

## Approaches Considered

**A. UI-owned list in the Model, Composer reports intent. Recommended.** The `Model` holds a `ComposerHistory` value. The `Composer` component emits `UiMsg::HistoryOlder` / `UiMsg::HistoryNewer` when an Up or Down would leave the draft, and the Model applies the result with the existing edit path. No Agent or protocol change. Complexity: low.

**B. Agent-owned list.** The Agent would record accepted submissions and serve them on request. This adds commands and events for a list that is UI input rather than Session state, and the Agent cannot see which key the user pressed. Rejected: it widens the protocol for no current requirement.

**C. List inside the Composer component.** Keeps everything in one place, but the Composer does not learn about acceptance (that lives in the Model's `AwaitingSubmission`), so it would need a second channel to hear about results. Rejected.

## Architecture

1. **State.** `ComposerHistory { entries: VecDeque<String>, position: HistoryPosition }` with
   `enum HistoryPosition { Draft, Browsing { index: usize, draft: String } }`.
   `entries` is oldest to newest and capped at 100 (a constant); when full, the oldest entry is dropped. `Browsing` holds the draft stashed on the first Up, so a stashed draft cannot exist while not browsing.
2. **Component.** In `Composer::on`, Up and Down with no modifiers (and Ctrl+P / Ctrl+N), when no picker is open and the Composer is not locked: if `move_cursor_vertically` reports no row in that direction, emit `UiMsg::HistoryOlder` (Up) or `UiMsg::HistoryNewer { agents_shortcut }` (Down) instead of moving, where `agents_shortcut` is true only for plain Down, so Ctrl+N never opens the Agents picker. Otherwise move the cursor as today. The question note editor (`plain_text`) sends neither. The Composer no longer returns `OpenPicker(Agents)` itself.
3. **Model: `HistoryOlder`.** With no entries, do nothing. In `Draft`, stash the current text and show the newest entry. In `Browsing { index > 0 }`, show `entries[index - 1]`. At `index == 0`, do nothing. The cursor goes to the end of the shown text.
4. **Model: `HistoryNewer`.** In `Browsing { index }`, show `entries[index + 1]`, or past the newest entry restore the stashed draft and return to `Draft`. In `Draft` with an empty Composer and `agents_shortcut` set, call `open_picker(Agents)` (the existing no-children guard applies). In `Draft` with text, do nothing.
5. **Detach on edit.** In `composer_changed`, if the position is `Browsing { index, .. }` and the Composer text differs from `entries[index]`, return to `Draft` and drop the stash. Showing an entry through `set_composer_edit` therefore must not detach, and an edited entry is treated as a normal draft. Not every Composer change goes through `composer_changed` (Ctrl-C and Esc clear, restored User Turns, the file picker), so `older(current)` and `newer(current)` also take the Composer text and detach first when it is not the shown entry.
6. **Recording.** In `finish_accepted_submission`, for `SubmissionSource::Composer { draft }` push `draft` unless it equals the newest entry, and set the position to `Draft`. `Picker` and the failure path record nothing and leave the position as it is.
7. **Disabled states.** The Composer does not emit the history intents while a picker or Modal is open, the Composer is locked while a submission is awaited, or a question or approval is active; these already take the keys. The Model also ignores the intents in those states.

## Trade-offs and Follow-up

- Moving the Agents shortcut from the component to the Model keeps one place that decides what Down means on an empty Composer, at the cost of changing the existing Composer test for that key.
- Detaching on edit drops the stashed draft: after Up, typing into the recalled entry and then returning with Down does not bring the original draft back. This keeps one simple state machine; a modified entry behaves like any other draft.
- The 100-entry cap is arbitrary and easy to change.
- Follow-ups, each their own spec: persistence across restarts (storage boundary, retention, privacy), and Ctrl+R reverse search over the stored list.

## Open Questions

None for this scope.
