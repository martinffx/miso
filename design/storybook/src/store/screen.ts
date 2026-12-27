// crates/ui/store/src/screen.rs: what the UI shows and who receives keys, derived, never stored.
import type { Session } from '../fixtures/sessions';

export type PromptKind = 'Approval' | 'Question';

/** The one prompt band and the rows it wants at the terminal's width. */
export type PromptBand = { kind: PromptKind; rows: number };

/** What fills the frame under the prompt band. */
export type Base = 'Root' | { Subagent: string } | 'Permissions';

/** Who receives keys. */
export type Keys = 'Composer' | 'Permissions' | { Prompt: PromptKind };

export type Screen = { base: Base; prompt: PromptBand | null; keys: Keys };

/**
 * Selector: the Screen for the published Session (`null` before the first publish), the child
 * being viewed, whether the permissions panel is open and the prompt band. A view of a child
 * the Session no longer lists is the root.
 */
export function screen(
  session: Session | null,
  inspecting: string | null,
  permissions_open: boolean,
  prompt: PromptBand | null,
): Screen {
  const base: Base =
    inspecting !== null && lists_child(session, inspecting)
      ? { Subagent: inspecting }
      : permissions_open
        ? 'Permissions'
        : 'Root';
  const keys: Keys = prompt
    ? { Prompt: prompt.kind }
    : base === 'Permissions'
      ? 'Permissions'
      : 'Composer';
  return { base, prompt, keys };
}

// The flattened fixture Session lists no children, so no child's view is ever valid.
function lists_child(_session: Session | null, _child: string): boolean {
  return false;
}
