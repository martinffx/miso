// Subset of crates/core/src/protocol.rs. Externally tagged unions, as serde shapes them.
export type ItemId = string;
export type SubmissionId = string;

/** What the user decides for one waiting call. The optional note is delivered to the model. */
export type Decision =
  | { Approve: { note?: string } }
  | { Deny: { note?: string } }
  | { Remember: { note?: string } };

/** Commands sent from the UI to the agent. */
export type Command =
  /** Route a command to its immutable runtime owner. */
  | { SessionCommand: { session_id: string; command: Command } }
  /** Submit exactly what the Composer held; the Agent decides what it means. */
  | { SubmitComposer: { submission_id: SubmissionId; text: string } }
  /** Decide one waiting call: approving starts it, denying settles it. */
  | { ToolApproval: { tool_item_id: ItemId; decision: Decision } }
  /** Abort the in-flight model call. */
  | 'Cancel';
