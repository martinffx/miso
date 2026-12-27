import type { Preview } from '@storybook/react-vite';
import '../src/index.css';

const preview: Preview = {
  parameters: { layout: 'padded', backgrounds: { disable: true } },
  // The Miso theme (miso.toml `theme`), mirrored from crates/ui/components/src/theme.rs as CSS variables in index.css.
  globalTypes: {
    theme: {
      description: 'Miso theme',
      toolbar: {
        title: 'Theme',
        icon: 'paintbrush',
        items: ['default', 'catppuccin', 'dracula', 'gruvbox', 'solarized'],
        dynamicTitle: true,
      },
    },
  },
  initialGlobals: { theme: 'default' },
  decorators: [
    (Story, context) => {
      document.documentElement.dataset.theme = context.globals.theme as string;
      return Story();
    },
  ],
};

export default preview;
