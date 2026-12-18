import { fireEvent, screen } from '@testing-library/react-native';
import { renderRouter } from 'expo-router/testing-library.js';

import { expoRoutes } from './test-support/expo-tree.js';

function visibleControl(name: string) {
  const control = screen.getAllByLabelText(name).at(-1);
  if (control === undefined) throw new Error(`No control named ${name}.`);
  return control;
}

async function press(name: string, heading: string): Promise<void> {
  await fireEvent.press(visibleControl(name));
  expect(screen.getAllByRole('header').at(-1)).toHaveTextContent(heading);
}

async function start(url: string, heading: string): Promise<void> {
  await renderRouter(expoRoutes, { initialUrl: url });
  expect(await screen.findByRole('header', { name: heading })).toBeTruthy();
}

describe('useGoUp on native', () => {
  it('pops to the list when the section reopened on a detail screen', async () => {
    await start('/', 'Today');
    await press('Open /library', 'Library');
    await press('Open /library/7', 'Item 7');
    await press('Section index', 'Today');
    await press('Section library', 'Item 7');
    await press('Up', 'Library');
    await press('Back', 'Today');
  });

  it('opens the destination after a cold deep link', async () => {
    await start('/library/7', 'Item 7');
    await press('Up', 'Library');
  });
});
