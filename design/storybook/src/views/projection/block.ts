// Subset of crates/ui/components/src/projection/block.rs. Flattened: bodies are plain lines.
export type ItemKind =
  | 'Thinking'
  | 'Question'
  | 'Shell'
  | 'Search'
  | 'Read'
  | 'Write'
  | 'Edit'
  | 'Web'
  | 'Docs'
  | 'Git'
  | 'Permission'
  | 'Error'
  | 'Unknown';

export type UserBlock = { text: string };
export type ItemCard = { kind: ItemKind; title: string; summary?: string; body: string[] };
export type AnswerBlock = { text: string };

export type RenderBlock =
  | { UserBlock: UserBlock }
  | { ItemCard: ItemCard }
  | { AnswerBlock: AnswerBlock };
