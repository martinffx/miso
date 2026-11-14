import type { Meta, StoryObj } from '@storybook/react-vite';
import { Viewport } from '../tui/viewport';
import { PromptPanel, type PromptTab } from './prompt';

// Static drawings of the shared panel as the Question Prompt fills it (src/ui/realm/components/question_prompt.rs);
// the mock has no Question Prompt adapter, so keys are not modelled here.

const consent: PromptTab<string> = {
  key: 'consent',
  label: 'Consent exceptions',
  state: 'Open',
  body: [
    {
      tone: 'Strong',
      text: 'When should a Shell Call run without asking for consent this time? I recommend built-in read-only defaults plus explicitly remembered rules; asking every time causes approval fatigue, while blanket session trust weakens consent too far.',
    },
  ],
  options: [
    {
      label: 'Defaults + remembered rules',
      description:
        'Recommended: preserve routine read-only defaults and rules the user explicitly remembers; everything else asks.',
    },
    { label: 'Remembered rules only', description: 'Remove built-in defaults, but let users remember approved command patterns.' },
    { label: 'Ask every time', description: 'Require a fresh decision for every Shell Call, with no reusable permission rules.' },
    { label: 'Trust the whole session', description: 'After one explicit trust decision, stop prompting for the rest of the session.' },
    { label: 'None of the above' },
  ],
};

const isolation: PromptTab<string> = {
  key: 'isolation',
  label: 'Isolation',
  state: 'Answered',
  body: [{ tone: 'Strong', text: 'Should Shell Calls guarantee isolation from malicious model-generated commands, or only user consent?' }],
  options: [{ label: 'Consent, not isolation' }, { label: 'Real sandbox' }],
};

type Args = { tabs: PromptTab<string>[]; selected: number; highlight: number; editingAt?: number; notes?: Record<number, string> };

const meta: Meta<Args> = {
  title: 'components/Question Prompt',
  args: { tabs: [consent], selected: 0, highlight: 0 },
  render: (args) => (
    <Viewport width={80}>
      <PromptPanel chip="Question" {...args} />
    </Viewport>
  ),
};
export default meta;

type Story = StoryObj<Args>;

/** One question: long prose wraps at words, descriptions keep their indent, options are tight. */
export const OneQuestion: Story = { name: 'One question' };
/** Two questions, the first answered: arrows and markers in the strip. */
export const TwoQuestions: Story = { name: 'Two questions', args: { tabs: [isolation, consent], selected: 1 } };
/** Tab opened a note: the editor sits under the option it belongs to. */
export const NoteOpen: Story = { name: 'Note open', args: { highlight: 1, editingAt: 1, notes: { 1: 'only for cargo' } } };
/** Notes saved on two options stay visible under them while none is being edited. */
export const NotesOnTwoOptions: Story = {
  name: 'Notes on two options',
  args: { highlight: 2, notes: { 0: 'mmm....', 1: 'something special' } },
};
