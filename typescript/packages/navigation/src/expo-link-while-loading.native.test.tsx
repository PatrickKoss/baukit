import { act, screen } from '@testing-library/react-native';
import { router } from 'expo-router';
import { useSyncExternalStore, type ComponentType } from 'react';
import { Text } from 'react-native';

import { press, start } from './test-support/expo-native.js';
import { expoRoutes } from './test-support/expo-tree.js';

const mockLinkListeners = new Set<(event: { url: string }) => void>();
jest.mock('expo-linking', () => ({
  ...jest.requireActual<typeof import('expo-linking')>('expo-linking'),
  createURL: (path: string) => `yourscheme://${path}`,
  addEventListener: (_type: 'url', listener: (event: { url: string }) => void) => {
    mockLinkListeners.add(listener);
    return { remove: () => mockLinkListeners.delete(listener) };
  },
}));

let isLoaded = false;
const loadListeners = new Set<() => void>();
const subscribeToLoad = (listener: () => void) => {
  loadListeners.add(listener);
  return () => loadListeners.delete(listener);
};

const TabLayout = expoRoutes['(tabs)/_layout']?.default ?? (() => null);

/** `Layout` once the app has loaded, and a loading page until then. */
const afterLoading = (Layout: ComponentType) =>
  function LoadingLayout() {
    const isOpen = useSyncExternalStore(subscribeToLoad, () => isLoaded);
    return isOpen ? <Layout /> : <Text accessibilityRole="header">Loading</Text>;
  };

const RootLayout = expoRoutes['_layout']?.default ?? (() => null);

const routes = { ...expoRoutes, '(tabs)/_layout': { default: afterLoading(TabLayout) } };
const routesWithoutRoot = { ...expoRoutes, _layout: { default: afterLoading(RootLayout) } };

const receiveLink = (path: string) =>
  act(() => {
    for (const listener of mockLinkListeners) listener({ url: `yourscheme://${path}` });
  });

async function finishLoading(heading: string): Promise<void> {
  await act(() => {
    isLoaded = true;
    for (const listener of loadListeners) listener();
  });
  expect(screen.getAllByRole('header').at(-1)).toHaveTextContent(heading);
}

/** Without an earlier screen, the button would open a parent and Back on Android would close the app. */
async function goBackThrough(headings: readonly string[]): Promise<void> {
  for (const heading of headings) {
    expect(router.canGoBack()).toBe(true);
    await press('Back', heading);
  }
  expect(router.canGoBack()).toBe(false);
}

beforeEach(() => {
  isLoaded = false;
});

describe.each([
  ['the tabs', routes],
  ['the stack above the tabs', routesWithoutRoot],
])('fullTabHistory on native, with a loading page in place of %s', (_place, app) => {
  it.each([
    { from: '/', link: '/plans?q=1', opens: 'Plans q1', back: ['Today'] },
    { from: '/plans?q=1', link: '/orders', opens: 'Orders', back: ['Plans q1'] },
    { from: '/', link: '/library/7', opens: 'Item 7', back: ['Library', 'Today'] },
    { from: '/library/7', link: '/plans', opens: 'Plans', back: ['Item 7', 'Library'] },
    { from: '/library/7', link: '/library/8', opens: 'Item 8', back: ['Library'] },
    { from: '/library', link: '/library/8', opens: 'Item 8', back: ['Library'] },
    { from: '/plans', link: '/plans?q=1', opens: 'Plans q1', back: [] },
  ])('$link that arrives after a start on $from goes back to $back', async (walk) => {
    await start(walk.from, 'Loading', app);
    await receiveLink(walk.link);
    await finishLoading(walk.opens);
    await goBackThrough(walk.back);
  });
});

describe('fullTabHistory on native, in tabs that open after a loading page', () => {
  it('goes back to the start after several links', async () => {
    await start('/', 'Loading', routes);
    await receiveLink('/plans');
    await receiveLink('/orders');
    await finishLoading('Orders');
    await goBackThrough(['Today']);
  });

  it('goes back to the first tab when a screen had replaced the start', async () => {
    await start('/', 'Loading', routes);
    await act(() => {
      router.replace('/plans');
    });
    await receiveLink('/library/7');
    await finishLoading('Item 7');
    await goBackThrough(['Library', 'Today']);
  });

  it('has no Back from the link that started the app', async () => {
    await start('/plans?q=1', 'Loading', routes);
    await finishLoading('Plans q1');
    expect(router.canGoBack()).toBe(false);
  });

  it('has no Back from a screen that replaced the start', async () => {
    await start('/', 'Loading', routes);
    await act(() => {
      router.replace('/plans');
    });
    await finishLoading('Plans');
    expect(router.canGoBack()).toBe(false);
  });
});
