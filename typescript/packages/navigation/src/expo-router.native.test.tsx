import { router } from 'expo-router';

import { press, start } from './test-support/expo-native.js';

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
