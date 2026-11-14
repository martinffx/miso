// src/ui/realm/components/permission_prompt.rs
import { useState } from 'react';
import type { ItemId } from '../agent/protocol';
import type { ApprovalCall } from '../fixtures/sessions';
import { useKeys } from '../tui/keys';
import type { UiMsg } from '../realm/types';
import { sanitizeTerminalText } from '../views/text';
import { PromptPanel, type PromptTab } from './prompt';

/** Lines of a command shown before the rest is folded behind "view all". */
const COMMAND_CLIP_LINES = 12;

type Choice = 'RunOnce' | 'AlwaysAllow' | 'Deny';

/** The options a call shows depend on whether it offers rules. */
function choices(call: ApprovalCall): Choice[] {
  return call.offered_rules.length > 0 ? ['RunOnce', 'AlwaysAllow', 'Deny'] : ['RunOnce', 'Deny'];
}

const optionOf = (choice: Choice) =>
  choice === 'RunOnce'
    ? { label: 'Run once' }
    : choice === 'AlwaysAllow'
      ? { label: 'Run and always allow', description: 'Also allows, without asking, the rules listed above.' }
      : { label: 'Deny' };

function body(call: ApprovalCall): string[] {
  const lines = ['Command (tabs display as spaces):'];
  const command = sanitizeTerminalText(call.command)
    .split('\n')
    .map((line) => `  ${line}`);
  lines.push(...command.slice(0, COMMAND_CLIP_LINES));
  // The clip is shown statically: the mock has no `V` toggle.
  if (command.length > COMMAND_CLIP_LINES) {
    lines.push(`  [${command.length - COMMAND_CLIP_LINES} more lines] press V to view all`);
  }
  if (call.offered_rules.length > 0) {
    lines.push('Run and always allow also allows, without asking, in the main session and all Subagent Runs:');
    lines.push(...call.offered_rules.map((rule) => `  ${sanitizeTerminalText(rule)}`));
  }
  return lines;
}

/** The Permission Prompt has no Selector: root passes the waiting calls, as the Model pushes into it. */
export type PermissionPromptProps = {
  calls: ApprovalCall[];
  /** Whether the prompt has the keyboard. */
  active: boolean;
  onMsg: (msg: UiMsg) => void;
  /** The session named in the chip, and how many sessions wait. */
  owner?: string;
  waiting?: number;
};

export function PermissionPrompt({ calls, active, onMsg, owner = 'main', waiting = 1 }: PermissionPromptProps) {
  // The selected tab is tracked by id (reconciled_selection): it survives reordering and falls back to the first tab.
  const [selected, setSelected] = useState<ItemId | null>(null);
  const [highlights, setHighlights] = useState<Record<ItemId, number>>({});
  // Calls whose decision left: the tab is Sent and cannot be answered twice. Stands in for the Model's prompt queue (PromptAction::Sent).
  const [sent, setSent] = useState<ReadonlySet<ItemId>>(new Set());

  const tabs: PromptTab<ItemId>[] = calls.map((call, i) => ({
    key: call.tool_item_id,
    label: `${i + 1}. Shell command`,
    body: body(call),
    options: choices(call).map(optionOf),
    state: sent.has(call.tool_item_id) ? 'Sent' : 'Open',
  }));
  const chip = waiting > 1 ? `Approve · ${owner} · 1 of ${waiting}` : `Approve · ${owner}`;
  const index = Math.max(calls.findIndex((c) => c.tool_item_id === selected), 0);
  const call = calls[index];
  const highlight = call ? (highlights[call.tool_item_id] ?? 0) : 0;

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
      if (key.shift || sent.has(call.tool_item_id)) return true;
      const choice = choices(call)[highlight];
      const decision =
        choice === 'RunOnce' ? { Approve: {} } : choice === 'AlwaysAllow' ? { Remember: {} } : { Deny: {} };
      onMsg({ Decide: [call.tool_item_id, decision] });
      setSent(new Set(sent).add(call.tool_item_id));
      // A commit moves to the next open tab.
      const next = calls.findIndex((c, i) => i > index && !sent.has(c.tool_item_id));
      if (next >= 0) setSelected(calls[next].tool_item_id);
      return true;
    }
    if (typeof key.code === 'object' && /^[1-9]$/.test(key.code.Char)) {
      highlightTo(Number(key.code.Char) - 1);
      return true;
    }
    return false;
  }, active);

  return <PromptPanel chip={chip} tabs={tabs} selected={index} highlight={highlight} />;
}
