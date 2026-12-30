/** One invented change, planned twice. Sample text for the Plan Mode stories, not a real ticket. */
export const PLAN_PATH = '~/.miso/plans/miso-dbe2290c93e9/sleepy-tofu-preview-themes.md';

/** Recommended: opens with what changes for the user, then what to build, reuse and check. */
export const clearPlan = `# Preview themes in the picker

## Summary

Moving through \`/theme\` will show each theme on the whole screen straight away. Enter keeps it and Esc puts the old one back. Today you have to choose a theme before you can see it, so trying three means opening the picker three times.

## Decisions

- **Preview is local to your terminal.** Other terminals on the same Session don't change.
- **Nothing is saved until Enter.** Quitting during a preview keeps the old theme.
- **Left out:** previewing in \`/config\`, and editing themes.

## Approach

1. **Hold the previewed theme beside the saved one.** The UI Store gets one optional value. While it is set, everything draws with it.
2. **Set it as the highlight moves.** The picker sends the highlighted theme on each move.
3. **Clear it on the way out.** Enter saves first and then clears. Esc, Ctrl+C and a closed picker only clear.

The risk is a preview that outlives the picker, for example when a permission prompt replaces it. Clearing it whenever the picker leaves the screen covers every exit in one place.

## Files to change

- \`crates/ui/store/src/ui.rs\`: the previewed theme, and \`active_theme\` choosing between the two.
- \`crates/ui/views/src/picker/modal.rs\`: report the highlight, and clear on leaving.
- \`docs/usage.md\`: describe the preview under \`/theme\`.

## Reuse

- \`active_theme\` already feeds every View, so no View needs to change.
- The picker already saves on Enter. That path stays as it is.

## Verification

- Move through three themes and check that the frame changes each time.
- Press Esc and check that the first theme is back.
- Raise a permission prompt during a preview and check that the old theme returns.
- Run \`make lint\` and \`make test\`.
`;

/** The same change in the style of the one draft Miso has saved so far: dense, and hard to follow cold. */
export const densePlan = `## Goal
Preview themes from \`/theme\`. Preserve existing save semantics, keep other Clients unaffected and avoid touching unrelated picker behaviour. Single branch from current local \`main\`.

## Implementation
- **\`ui.rs\` store state.** Add an optional preview to \`UiState\` with a matching \`UiAction\`, reduce it alongside the existing theme and have \`active_theme\` resolve preview before saved. Preserve memoisation, sameness and the frame predicates. Do not persist. Do not add protocol.
- **\`modal.rs\` highlight reporting.** Emit on movement, clear on Enter after the save, clear on Esc, clear on Ctrl+C and clear on unmount. Require exact ordering so the saved theme never flashes. Preserve filter text, selection and scroll.
- **Env lock and no-config paths.** Keep session-only behaviour when an env var locks the key or no config is loaded. Verify the lock message is unchanged and still wins over a preview.
- **Prompt replacement.** A Permission Prompt can take the frame during a preview. Clear through the same unmount path. Do not special-case prompts.

## Checks
1. Focused store tests, then picker tests, then an app-level frame test. Reproduce the leftover preview first.
2. One independent reviewer for correctness, regressions, scope and coverage. Resolve blockers before merging.
3. Run \`make lint\` and \`make test\` on the candidate. Update \`docs/usage.md\`. No pushes or PRs without separate approval.

**Challenged:** Review caught that clearing on Esc alone misses prompt replacement. Next candidates: \`/config\` preview, custom themes.
`;
