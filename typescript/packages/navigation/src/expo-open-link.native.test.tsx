import { act, screen } from '@testing-library/react-native';
import { router, type Href } from 'expo-router';
import { store } from 'expo-router/build/global-state/store.js';
import { useEffect } from 'react';
import { Platform } from 'react-native';

import { useOpenLink } from './expo-router.js';
import { press, start, tap } from './test-support/expo-native.js';
import { expoRoutes } from './test-support/expo-tree.js';

const RootLayout = expoRoutes['_layout']?.default ?? (() => null);
let openLink: (link: Href) => void;

function RootLayoutWithLinks() {
  const open = useOpenLink();
  useEffect(() => {
    openLink = open;
  }, [open]);
  return <RootLayout />;
}

const startAt = (url: string, heading: string) =>
  start(url, heading, { ...expoRoutes, _layout: { default: RootLayoutWithLinks } });

async function follow(link: Href, heading: string): Promise<void> {
  await act(() => {
    openLink(link);
  });
  expect(screen.getAllByRole('header').at(-1)).toHaveTextContent(heading);
}

const address = () => store.getRouteInfo().pathnameWithParams;

describe('useOpenLink', () => {
  it('puts the start page of the section below the page when the tabs mount after the link', async () => {
    await startAt('/settings', 'Settings');
    await follow('/library/7?q=1', 'Item 7 q1');
    expect(address()).toBe('/library/7?q=1');
    await press('Back', 'Library');
    expect(router.canGoBack()).toBe(false);
  });

  it('opens the same screens as a cold start with the link', async () => {
    await startAt('/library/7?q=1', 'Item 7 q1');
    await press('Back', 'Library');
    const afterColdStart = address();
    await screen.unmount();
    await startAt('/settings', 'Settings');
    await follow('/library/7?q=1', 'Item 7 q1');
    await press('Back', 'Library');
    expect(address()).toBe(afterColdStart);
  });

  it('replaces the open tab', async () => {
    await startAt('/', 'Today');
    await press('Open /plans', 'Plans');
    await follow('/library/7', 'Item 7');
    expect(address()).toBe('/library/7');
    await press('Back', 'Library');
    await press('Back', 'Today');
    expect(router.canGoBack()).toBe(false);
  });

  it('replaces the open page of the same section', async () => {
    await startAt('/library/8', 'Item 8');
    await follow('/library/7', 'Item 7');
    await press('Back', 'Library');
    expect(router.canGoBack()).toBe(false);
  });

  it('opens the page above the start page of the section that is open', async () => {
    await startAt('/library?filter=open', 'Library open');
    await follow('/library/7?q=1', 'Item 7 q1');
    expect(address()).toBe('/library/7?q=1');
    await press('Back', 'Library open');
    expect(router.canGoBack()).toBe(false);
  });

  it('puts the start page below when the section shows only another page', async () => {
    await startAt('/settings', 'Settings');
    await act(() => {
      router.replace('/library/8');
    });
    await follow('/library/7', 'Item 7');
    await press('Back', 'Library');
    expect(router.canGoBack()).toBe(false);
  });

  it('keeps the screens of a section that the user left before', async () => {
    await startAt('/library', 'Library');
    await press('Open /plans', 'Plans');
    await follow('/library/7', 'Item 7');
    expect(address()).toBe('/library/7');
    await press('Back', 'Library');
    expect(router.canGoBack()).toBe(false);
  });

  it.each([
    { link: '/library?filter=open', heading: 'Library open' },
    { link: '/plans?q=1', heading: 'Plans q1' },
    { link: '/help', heading: 'Help' },
  ] as const)('opens $link, which has no start page below it, alone', async ({ link, heading }) => {
    await startAt('/settings', 'Settings');
    await follow(link, heading);
    expect(address()).toBe(link);
    expect(router.canGoBack()).toBe(false);
  });

  it('opens the page alone when a route guard hides the start page', async () => {
    await start('/settings', 'Settings', {
      ...expoRoutes,
      _layout: {
        default: RootLayoutWithLinks,
        unstable_settings: { initialRouteName: '(tabs)' },
      },
    });
    await tap('Sign out');
    await follow('/help', 'Help');
    expect(address()).toBe('/help');
  });

  it('opens the page alone in a browser, which has a history of its own', async () => {
    await startAt('/settings', 'Settings');
    await act(() => {
      const platform = jest.replaceProperty(Platform, 'OS', 'web');
      openLink('/library/7?q=1');
      platform.restore();
    });
    expect(screen.getAllByRole('header').at(-1)).toHaveTextContent('Item 7 q1');
    expect(address()).toBe('/library/7?q=1');
    expect(router.canGoBack()).toBe(false);
  });
});
