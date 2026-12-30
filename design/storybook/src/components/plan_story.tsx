// Shared story frame for the Plan Mode proposals: a fixed-size terminal and a line saying what was decided.
import { useState, type ComponentProps } from 'react';
import { action } from 'storybook/actions';
import { clearPlan, PLAN_PATH } from '../fixtures/plan';
import { Viewport } from '../tui/viewport';
import { PlanReview, type PlanDecision } from './plan_review';

const logDecision = action('PlanDecision');

export type ReviewArgs = { width: number; height: number } & Partial<
  Omit<ComponentProps<typeof PlanReview>, 'height' | 'onDecide'>
>;

export const describe = (decision: PlanDecision): string => {
  if (decision === 'Dismiss') return 'Cancelled. The plan is kept and nothing is built.';
  if (decision === 'Edit') return 'Your editor opens the plan file.';
  if ('Feedback' in decision) return `Miso keeps planning with: "${decision.Feedback}"`;
  const { context, feedback } = decision.Build;
  const where = context === 'Clear' ? 'Builds in a new Session' : 'Builds here';
  return `${where}${feedback ? `, with your feedback: "${feedback}"` : ''}.`;
};

/** Outside the terminal, so it is never mistaken for part of the design. */
export function Caption({ children }: { children: string }) {
  return (
    <p style={{ color: '#a3a3a3', font: '13px system-ui', margin: '8px 0', maxWidth: '110ch' }}>{children}</p>
  );
}

export function ReviewFrame({ width, height, ...review }: ReviewArgs) {
  const [decision, setDecision] = useState<PlanDecision | null>(null);
  return (
    <>
      <Viewport width={width} height={height}>
        <PlanReview
          markdown={clearPlan}
          path={PLAN_PATH}
          {...review}
          height={height}
          onDecide={(next) => {
            logDecision(next);
            setDecision(next);
          }}
        />
      </Viewport>
      <Caption>
        {decision ? describe(decision) : 'Mock-up: ↑/↓ or 1-3 choose, Ctrl+↑/↓ scroll, Enter confirms.'}
      </Caption>
    </>
  );
}
