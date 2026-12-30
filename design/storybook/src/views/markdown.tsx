// Stand-in for crates/ui/components/src/markdown: headings, lists, paragraphs, bold, inline code and fences only.
import type { StyledSpan } from '../tui/text';
import type { StyleName } from '../theme';

export type Row = StyledSpan[];

/** Bold and inline code of one block of text; everything else takes `base`. */
function inline(text: string, base: StyleName): StyledSpan[] {
  return text
    .split(/(\*\*[^*]+\*\*|`[^`]+`)/)
    .filter((part) => part !== '')
    .map((part) =>
      part.startsWith('**')
        ? { text: part.slice(2, -2).replaceAll('`', ''), style: 'primary_bold' }
        : part.startsWith('`')
          ? { text: part.slice(1, -1), style: 'read_accent' }
          : { text: part, style: base },
    );
}

/** Styled spans wrapped at words, with a first-row marker and a hanging indent of the same width. */
function wrap(spans: StyledSpan[], width: number, marker = ''): Row[] {
  const indent = ' '.repeat([...marker].length);
  const max = Math.max(1, width - indent.length);
  // One word can span styles (`code`, then a comma), so words are runs of pieces.
  const words: StyledSpan[][] = [[]];
  for (const span of spans) {
    for (const piece of span.text.split(/(\s+)/)) {
      if (piece === '') continue;
      if (/^\s/.test(piece)) words.push([]);
      else words[words.length - 1].push({ text: piece, style: span.style });
    }
  }
  const rows: Row[] = [];
  let row: Row = [];
  let used = 0;
  const flush = () => {
    rows.push([{ text: rows.length === 0 ? marker : indent, style: 'secondary' }, ...row]);
    row = [];
    used = 0;
  };
  for (const word of words.filter((w) => w.length > 0)) {
    const size = word.reduce((n, piece) => n + [...piece.text].length, 0);
    if (used > 0 && used + 1 + size > max) flush();
    if (used > 0) {
      row.push({ text: ' ', style: 'answer_text' });
      used += 1;
    }
    row.push(...word);
    used += size;
  }
  flush();
  return rows;
}

/** The rows that draw `source` in `width` columns. */
export function markdownRows(source: string, width: number): Row[] {
  const rows: Row[] = [];
  let fenced = false;
  for (const line of source.trim().split('\n')) {
    if (line.startsWith('```')) {
      fenced = !fenced;
      continue;
    }
    if (fenced) {
      rows.push([{ text: `  ${line}`, style: 'read_accent' }]);
      continue;
    }
    const heading = /^#+ (.*)$/.exec(line);
    const item = /^(\s*)([-*]|\d+\.) (.*)$/.exec(line);
    if (line.trim() === '') rows.push([]);
    else if (heading) rows.push(...wrap(inline(heading[1], 'accent_bold'), width));
    else if (item) rows.push(...wrap(inline(item[3], 'answer_text'), width, `${item[1]}${item[2]} `));
    else rows.push(...wrap(inline(line, 'answer_text'), width));
  }
  return rows;
}
