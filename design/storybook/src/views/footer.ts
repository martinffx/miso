// Subset of crates/ui/components/src/footer.rs.
import type { StyledSpan } from '../tui/text';
import { sanitizeTerminalText } from './text';
export const EXIT_CONFIRMATION_WINDOW = 1500; // ms

export type DiffStat = { insertions: number; deletions: number };

/** Branch and diff read by one probe. */
export type GitSnapshot =
  /** Detached HEAD or no repository: both git segments are hidden. */
  | 'NoBranch'
  /** On a branch. `diff` absent is an unborn branch, which has no `HEAD` to diff. */
  | { Branch: { name: string; diff?: DiffStat } };

/** After a first Ctrl-C the window is armed; a second Ctrl-C inside it quits. `until` is epoch ms. */
export type ExitConfirmation = 'Disarmed' | { Armed: { until: number } };

export const arm = (now: number): ExitConfirmation => ({
  Armed: { until: now + EXIT_CONFIRMATION_WINDOW },
});

export const isArmed = (exit: ExitConfirmation, now: number): boolean =>
  exit !== 'Disarmed' && now < exit.Armed.until;

/** `status_bar_line`: `  Model: gpt-5   ⎇ main  (+3,-1)`. */
export function statusBarLine(model: string, git: GitSnapshot | null): StyledSpan[] {
  const spans: StyledSpan[] = [
    { text: '  Model: ', style: 'secondary' },
    { text: sanitizeTerminalText(model), style: 'accent_bold' },
  ];
  if (git && git !== 'NoBranch') {
    const { name, diff } = git.Branch;
    spans.push({ text: `   ⎇ ${sanitizeTerminalText(name)}`, style: 'git_accent' });
    if (diff) {
      spans.push(
        { text: '  (', style: 'secondary' },
        { text: `+${diff.insertions}`, style: 'diff_add' },
        { text: ',', style: 'secondary' },
        { text: `-${diff.deletions}`, style: 'diff_delete' },
        { text: ')', style: 'secondary' },
      );
    }
  }
  return spans;
}

/** How a copy ended. */
export type CopyOutcome = 'Copied' | 'SentToTerminal' | { Failed: string };

/** `copy_outcome_line`: the Mode Line for a moment after a copy. */
export function copyOutcomeLine(outcome: CopyOutcome): StyledSpan[] {
  if (outcome === 'Copied') return [{ text: '  Copied to clipboard', style: 'accent_bold' }];
  if (outcome === 'SentToTerminal') {
    return [{ text: "  Sent to the terminal's clipboard", style: 'accent_bold' }];
  }
  const why = sanitizeTerminalText(outcome.Failed.split(/\r?\n/).join(' '));
  return [{ text: `  Copy failed: ${why}`, style: 'error_accent' }];
}

/** `mode_line_armed`: the Mode Line when the caller already knows whether the exit window is open. */
export function modeLineArmed(mode: string, armed: boolean): StyledSpan[] {
  if (armed) return [{ text: '  Press Ctrl-C again to exit', style: 'error_accent' }];
  return [
    { text: `  ⏵⏵ ${sanitizeTerminalText(mode)} mode`, style: 'accent_bold' },
    { text: ' (shift+tab to cycle)', style: 'secondary' },
  ];
}
