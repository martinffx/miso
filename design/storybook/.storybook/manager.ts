import { addons } from 'storybook/manager-api';

// Storybook shortcuts would steal 1, 3 and Esc from the story.
addons.setConfig({ enableShortcuts: false });
