// Subset of crates/ui/views/src/types.rs.
import type { Decision, ItemId } from '../agent/protocol';

export type InterruptSource = 'CtrlC' | 'Esc';

export type UiMsg =
  | { SubmitComposer: string }
  /** One decision for a waiting call, from the shared prompt panel; it takes effect at once. */
  | { Decide: [ItemId, Decision] }
  | { Interrupt: InterruptSource };
