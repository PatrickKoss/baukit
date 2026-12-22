import { fireEvent, screen } from '@testing-library/react-native';
import { router } from 'expo-router';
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

  it('leaves a screen above the tabs for a section without a stack', async () => {
    await start('/library', 'Library');
    await press('Open /settings', 'Settings');
    await press('Up', 'Today');
    expect(router.canDismiss()).toBe(false);
    await press('Back', 'Library');
  });

  it('leaves a screen above the tabs for a section with a stack', async () => {
    await start('/library', 'Library');
    await press('Open /plans', 'Plans');
    await press('Open /help', 'Help');
    await press('Up', 'Library');
    expect(router.canDismiss()).toBe(false);
    await press('Back', 'Plans');
  });
});

describe('fullTabHistory on native, after a cold start in a section with a stack', () => {
  it('leaves no second entry when the user returns to the first screen', async () => {
    await start('/library', 'Library');
    await press('Open /orders/gift', 'Gift');
    await press('Up', 'Library');
    expect(router.canGoBack()).toBe(false);
  });

  it('leaves no entry for a screen that the stack of the section still holds', async () => {
    await start('/library/7', 'Item 7');
    await press('Open /plans', 'Plans');
    await press('Replace with /library/8', 'Item 8');
    await press('Back', 'Item 7');
    await press('Back', 'Library');
    expect(router.canGoBack()).toBe(false);
  });

  it('returns to the first screen with its own parameters', async () => {
    await start('/library?filter=open', 'Library open');
    await press('Open /plans', 'Plans');
    await press('Replace with /library', 'Library');
    await press('Back', 'Library open');
    expect(router.canGoBack()).toBe(false);
  });

  it('returns to the first screen with its own parameters after a screen in between', async () => {
    await start('/library', 'Library');
    await press('Open /plans', 'Plans');
    await press('Open /', 'Today');
    await press('Replace with /library?filter=open', 'Library open');
    await press('Back', 'Plans');
    await press('Back', 'Library');
    expect(router.canGoBack()).toBe(false);
  });

  it('returns to the first screen with its own parameters after opening the section again', async () => {
    await start('/library?filter=open', 'Library open');
    await press('Open /plans', 'Plans');
    await press('Open /library', 'Library');
    await press('Back', 'Plans');
    await press('Back', 'Library open');
    expect(router.canGoBack()).toBe(false);
  });
});

describe('useGoUp on native, on a screen of the tabs without a stack of its own', () => {
  it('opens the destination after a cold deep link', async () => {
    await start('/orders/history', 'Order history');
    await press('Up', 'Orders');
  });

  it('returns to the list the user came from without a second entry for it', async () => {
    await start('/', 'Today');
    await press('Open /orders', 'Orders');
    await press('Open /orders/history', 'Order history');
    await press('Up', 'Orders');
    await press('Back', 'Today');
  });

  it('replaces the screen when another tab linked to it', async () => {
    await start('/plans', 'Plans');
    await press('Open /orders/history', 'Order history');
    await press('Up', 'Orders');
    await press('Back', 'Plans');
  });

  it('opens the destination when the stack around the tabs has a screen below', async () => {
    await start('/settings', 'Settings');
    await press('Open /orders/history', 'Order history');
    expect(router.canDismiss()).toBe(true);
    await press('Up', 'Orders');
    await press('Back', 'Settings');
  });

  it('opens a destination with parameters', async () => {
    await start('/plans', 'Plans');
    await press('Open /orders/receipt', 'Receipt');
    await press('Up', 'Orders open');
    await press('Back', 'Plans');
  });

  it('opens the destination above the screen where the user left another section', async () => {
    await start('/library', 'Library');
    await press('Open /library/7', 'Item 7');
    await press('Open /orders/gift', 'Gift');
    await press('Up', 'Library');
    await press('Back', 'Item 7');
  });

  it('opens the destination in a production build', async () => {
    await start('/orders/history', 'Order history');
    const replaced = jest.replaceProperty(process, 'env', {
      ...process.env,
      NODE_ENV: 'production',
    });
    await press('Up', 'Orders');
    replaced.restore();
  });
});
