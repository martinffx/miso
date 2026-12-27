// crates/ui/components/src/projection/render.rs. Truncation only: no wrapping, no padding (the Viewport clips).
import type { StyleName } from '../../theme';
import type { StyledSpan } from '../../tui/text';
import { sanitizeTerminalText } from '../text';
import type { AnswerBlock, ItemCard, ItemKind, RenderBlock, UserBlock } from './block';

export type RenderedLine = StyledSpan[];

/** `truncate_to_display_width` (one cell per char in the mock). */
export const truncate = (text: string, max: number): string => [...text].slice(0, Math.max(0, max)).join('');

/** `summarize_tool_input`: first non-empty line, trimmed, at most 80 cells. */
const summarize = (text: string): string => {
  const first = sanitizeTerminalText(text).split('\n').map((l) => l.trim()).find((l) => l !== '');
  return first === undefined ? '' : truncate(first, 80);
};

/** `item_kind_style`. */
const kindStyle: Record<ItemKind, StyleName> = {
  Thinking: 'thinking_accent',
  Question: 'accent_bold',
  Shell: 'shell_accent',
  Search: 'search_accent',
  Read: 'read_accent',
  Write: 'edit_accent',
  Edit: 'edit_accent',
  Web: 'web_accent',
  Docs: 'docs_accent',
  Git: 'git_accent',
  Permission: 'permission_accent',
  Error: 'error_accent',
  Unknown: 'item_card_prefix',
};

/** `render_blocks_to_lines`. */
export function renderBlocksToLines(blocks: RenderBlock[], width: number): RenderedLine[] {
  const out: RenderedLine[] = [];
  for (const block of blocks) {
    const lines = renderBlock(block, width);
    if (lines.length === 0) continue;
    // `prepend_blank_lines` (commit.rs): one blank line separates each block from what came before.
    if (out.length > 0) out.push([]);
    out.push(...lines);
  }
  return out;
}

function renderBlock(block: RenderBlock, width: number): RenderedLine[] {
  if ('UserBlock' in block) return renderUserBlock(block.UserBlock, width);
  if ('ItemCard' in block) return renderItemCard(block.ItemCard, width);
  return renderAnswerBlock(block.AnswerBlock, width);
}

/** `render_user_block`: `> ` then each logical line, cut at the width. */
function renderUserBlock({ text }: UserBlock, width: number): RenderedLine[] {
  return sanitizeTerminalText(text)
    .split('\n')
    .map((line) => [{ text: truncate(`> ${line}`, width), style: 'user_block_text' }]);
}

/** `render_item_card`: `⏺ Title(summary)`, then body rows, then `    ... N lines hidden`. */
function renderItemCard(card: ItemCard, width: number): RenderedLine[] {
  if (card.kind === 'Thinking') return renderThinkingCard(card, width);
  const summary = card.summary === undefined ? '' : summarize(card.summary);
  const header: StyledSpan[] = [
    { text: '⏺', style: 'item_card_prefix' },
    { text: ' ', style: 'item_card_body' },
    { text: sanitizeTerminalText(card.title), style: kindStyle[card.kind] },
  ];
  if (summary) header.push({ text: `(${summary})`, style: 'item_card_body' });

  // `render_item_card_body`: 5 logical lines, 10 when the body opens with `stdout: `/`stderr: `, all for a Question.
  const first = card.body[0] ?? '';
  const limit =
    card.kind === 'Question' ? Infinity : first.startsWith('stdout: ') || first.startsWith('stderr: ') ? 10 : 5;
  const diffy = card.kind === 'Edit' || card.kind === 'Write';
  const body = card.body.slice(0, limit).map((raw, i): RenderedLine => {
    const line = sanitizeTerminalText(raw);
    const style: StyleName = !diffy
      ? 'item_card_body'
      : line.startsWith('+') ? 'diff_add' : line.startsWith('-') ? 'diff_delete' : 'item_card_body';
    return [{ text: truncate(`${i === 0 ? '  - ' : '    '}${line}`, width), style }];
  });
  const hidden = card.body.length - Math.min(card.body.length, limit);
  if (hidden > 0) body.push([{ text: `    ... ${hidden} lines hidden`, style: 'muted' }]);
  return [header, ...body];
}

/** `render_thinking_card`: the title only, in the thinking accent. */
function renderThinkingCard({ title }: ItemCard, width: number): RenderedLine[] {
  return sanitizeTerminalText(title)
    .split('\n')
    .map((line) => [{ text: truncate(line, width), style: 'thinking_accent' }]);
}

/** `render_answer_block`: `⏺ ` on the first row, two spaces after; empty rows stay empty. */
function renderAnswerBlock({ text }: AnswerBlock, width: number): RenderedLine[] {
  let first = true;
  return sanitizeTerminalText(text)
    .split('\n')
    .map((line): RenderedLine => {
      if (line === '') {
        first = false;
        return [];
      }
      const prefix = first ? '⏺ ' : '  ';
      first = false;
      return [{ text: truncate(`${prefix}${line}`, width), style: 'item_card_body' }];
    });
}
