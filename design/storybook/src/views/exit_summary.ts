// crates/ui/components/src/exit_summary.rs
// The logo (views/banner.rs) and the number formats (views/footer.rs) are copied here: the mock has
// neither on its own.

const LOGO = [
  '███╗   ███╗██╗███████╗ ██████╗',
  '████╗ ████║██║██╔════╝██╔═══██╗',
  '██╔████╔██║██║███████╗██║   ██║',
  '██║╚██╔╝██║██║╚════██║██║   ██║',
  '██║ ╚═╝ ██║██║███████║╚██████╔╝',
  '╚═╝     ╚═╝╚═╝╚══════╝ ╚═════╝',
];

/** `cost` is in millionths of a dollar. */
export type SessionUsage = {
  tokens: { input: number; cached: number; output: number };
  cost: number;
  cost_incomplete: boolean;
};

export type ResumableSession = { id: string; usage: SessionUsage };

const isEmpty = ({ tokens, cost, cost_incomplete }: SessionUsage) =>
  !tokens.input && !tokens.cached && !tokens.output && !cost && !cost_incomplete;

const formatTokens = (count: number): string => {
  if (count < 1_000) return `${count}`;
  const [unit, suffix] = count < 1_000_000 ? [1_000, 'k'] : [1_000_000, 'M'];
  return `${Math.floor(count / unit)}.${Math.floor((count % unit) / (unit / 10))}${suffix}`;
};

const formatCost = ({ cost, cost_incomplete }: SessionUsage): string | null => {
  if (cost === 0 && cost_incomplete) return null;
  const suffix = cost_incomplete ? '+' : '';
  if (cost > 0 && cost < 10_000) return `<$0.01${suffix}`;
  return `$${(Math.round(cost / 10_000) / 100).toFixed(2)}${suffix}`;
};

export function lines({ id, usage }: ResumableSession): string[] {
  const summary = [...LOGO, '', `Resume    miso --resume ${id}`];
  if (!isEmpty(usage)) {
    const { input, cached, output } = usage.tokens;
    const parts = [`↑${formatTokens(input)} ↓${formatTokens(output)}`, `⟳${formatTokens(cached)}`, formatCost(usage)];
    summary.push(`Usage     ${parts.filter(Boolean).join(' · ')}`);
  }
  return summary;
}
