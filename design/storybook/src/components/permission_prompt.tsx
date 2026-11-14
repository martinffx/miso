// src/ui/realm/components/permission_prompt.rs
import { useState } from 'react';
import type { ItemId } from '../agent/protocol';
import type { ApprovalCall } from '../fixtures/sessions';
import { useKeys } from '../tui/keys';
import type { UiMsg } from '../realm/types';
import { sanitizeTerminalText } from '../views/text';
import { PromptPanel, type BodyLine, type PromptTab } from './prompt';

/** Lines of a command shown before the rest is folded behind "view all". */
const COMMAND_CLIP_LINES = 12;

type Choice = 'RunOnce' | 'AlwaysAllow' | 'Deny';

/** The options a call shows depend on whether it offers rules. */
function choices(call: ApprovalCall): Choice[] {
  return call.offered_rules.length > 0 ? ['RunOnce', 'AlwaysAllow', 'Deny'] : ['RunOnce', 'Deny'];
}

/** AlwaysAllow names the rules it stores, beside the option that stores them. */
const optionOf = (call: ApprovalCall) => (choice: Choice) =>
  choice === 'RunOnce'
    ? { label: 'Run once' }
    : choice === 'AlwaysAllow'
      ? {
          label: 'Run and always allow',
          description: `Also allows ${call.offered_rules.map(sanitizeTerminalText).join(', ')}, here and in Subagent Runs`,
        }
      : { label: 'Deny' };

/** Widest tab label, in cells, before it is cut with `…`. */
const TAB_LABEL_CELLS = 24;

/** The tab label: the command's first line, so the tabs tell calls apart. */
function tabLabel(call: ApprovalCall): string {
  const first = [...sanitizeTerminalText(call.command).split('\n')[0]];
  return first.length > TAB_LABEL_CELLS ? `${first.slice(0, TAB_LABEL_CELLS - 1).join('')}…` : first.join('');
}

function body(call: ApprovalCall): BodyLine[] {
  const command = sanitizeTerminalText(call.command)
    .split('\n')
    .map((line, i): BodyLine => ({ tone: 'Strong', text: `${i === 0 ? '$' : ' '} ${line}` }));
  const lines: BodyLine[] = command.slice(0, COMMAND_CLIP_LINES);
  // The clip is shown statically: the mock has no `V` toggle.
  if (command.length > COMMAND_CLIP_LINES) {
    lines.push({ tone: 'Muted', text: `  ${command.length - COMMAND_CLIP_LINES} more lines · V to view all` });
  }
  if (call.command.includes('\t')) {
    lines.push({ tone: 'Muted', text: 'Tabs shown as spaces' });
  }
  return lines;
}

/** The Permission Prompt has no Selector: root passes the waiting calls, as the Model pushes into it. */
export type PermissionPromptProps = {
  calls: ApprovalCall[];
  /** Whether the prompt has the keyboard. */
  active: boolean;
  onMsg: (msg: UiMsg) => void;
  /** The Subagent Run named in the chip; undefined for the main session. And how many sessions wait. */
  owner?: string;
  waiting?: number;
  /** Seeds an open note on an option (stories); the note is local state afterwards. */
  initialNote?: { option: number; text: string };
};

export function PermissionPrompt({ calls, active, onMsg, owner, waiting = 1, initialNote }: PermissionPromptProps) {
  // The selected tab is tracked by id (reconciled_selection): it survives reordering and falls back to the first tab.
  const [selected, setSelected] = useState<ItemId | null>(null);
  const [highlights, setHighlights] = useState<Record<ItemId, number>>(
    initialNote && calls[0] ? { [calls[0].tool_item_id]: initialNote.option } : {},
  );
  // Calls whose decision left: the tab is Sent and cannot be answered twice. Stands in for the Model's prompt queue (PromptAction::Sent).
  const [sent, setSent] = useState<ReadonlySet<ItemId>>(new Set());

  const tabs: PromptTab<ItemId>[] = calls.map((call) => ({
    key: call.tool_item_id,
    label: tabLabel(call),
    body: body(call),
    options: choices(call).map(optionOf(call)),
    state: sent.has(call.tool_item_id) ? 'Sent' : 'Open',
  }));
  const chip = ['Approve', ...(owner ? [owner] : []), ...(waiting > 1 ? [`1 of ${waiting}`] : [])].join(' · ');
  const index = Math.max(calls.findIndex((c) => c.tool_item_id === selected), 0);
  const call = calls[index];
  const highlight = call ? (highlights[call.tool_item_id] ?? 0) : 0;

  // The note editor is open under the highlighted option. The mock shows it; typing into it is not modelled.
  const [notes] = useState<Record<number, string>>(initialNote ? { [initialNote.option]: initialNote.text } : {});
  const [editingAt, setEditingAt] = useState<number | undefined>(initialNote?.option);

  const commit = (n: number) => {
    if (!call || sent.has(call.tool_item_id)) return;
    const choice = choices(call)[n];
    const decision =
      choice === 'RunOnce' ? { Approve: {} } : choice === 'AlwaysAllow' ? { Remember: {} } : { Deny: {} };
    onMsg({ Decide: [call.tool_item_id, decision] });
    setSent(new Set(sent).add(call.tool_item_id));
    setEditingAt(undefined);
    // A commit moves to the next open tab.
    const next = calls.findIndex((c, i) => i > index && !sent.has(c.tool_item_id));
    if (next >= 0) setSelected(calls[next].tool_item_id);
  };

  const highlightTo = (n: number) => {
    if (!call || n < 0 || n >= choices(call).length) return;
    setHighlights((h) => ({ ...h, [call.tool_item_id]: n }));
  };

  useKeys((key) => {
    if (key.code === 'Esc') {
      onMsg({ Interrupt: 'Esc' });
      return true;
    }
    if (key.ctrl && typeof key.code === 'object' && key.code.Char === 'c') {
      onMsg({ Interrupt: 'CtrlC' });
      return true;
    }
    if (!call) return false;
    if (key.ctrl || key.alt) return false;
    if (key.code === 'Left' || key.code === 'Right') {
      setSelected(calls[Math.min(Math.max(index + (key.code === 'Left' ? -1 : 1), 0), calls.length - 1)].tool_item_id);
      return true;
    }
    if (key.code === 'Up' || key.code === 'Down') {
      highlightTo(highlight + (key.code === 'Up' ? -1 : 1));
      return true;
    }
    if (key.code === 'Enter') {
      if (!key.shift) commit(highlight);
      return true;
    }
    if (key.code === 'Tab') {
      setEditingAt((e) => (e === undefined ? highlight : undefined));
      return true;
    }
    // A number picks that option and answers with it, as Enter would.
    if (editingAt === undefined && typeof key.code === 'object' && /^[1-9]$/.test(key.code.Char)) {
      const n = Number(key.code.Char) - 1;
      if (n < choices(call).length) {
        highlightTo(n);
        commit(n);
      }
      return true;
    }
    return false;
  }, active);

  return <PromptPanel chip={chip} tabs={tabs} selected={index} highlight={highlight} editingAt={editingAt} notes={notes} />;
}
