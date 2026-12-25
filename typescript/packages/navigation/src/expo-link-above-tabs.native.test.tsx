import { act, fireEvent, screen } from '@testing-library/react-native';
import { router, Stack, type Href } from 'expo-router';
import { store } from 'expo-router/build/global-state/store.js';
import { useEffect, useState } from 'react';
import { Text, TextInput } from 'react-native';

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

const Item = expoRoutes['(tabs)/library/[id]']?.default ?? (() => null);

function ItemWithDraft() {
  const [draft, setDraft] = useState('');
  return (
    <>
      <Item />
      <TextInput accessibilityLabel="Draft" value={draft} onChangeText={setDraft} />
    </>
  );
}

const startAt = (url: string, heading: string) =>
  start(url, heading, {
    ...expoRoutes,
    _layout: { default: RootLayoutWithLinks },
    '(tabs)/library/[id]': { default: ItemWithDraft },
  });

async function go(open: () => void, heading: string): Promise<void> {
  await act(open);
  expect(screen.getAllByRole('header').at(-1)).toHaveTextContent(heading);
}

const follow = (link: Href, heading: string) =>
  go(() => {
    openLink(link);
  }, heading);

const address = () => store.getRouteInfo().pathnameWithParams;

/** The pages of the root stack from the bottom up. */
const rootPages = () =>
  store.navigationRef.getRootState().routes[0]?.state?.routes.map(({ name }) => name);

/** The headings and addresses that Back shows until it leaves the app. */
async function backPath(): Promise<string[]> {
  const path: string[] = [];
  while (path.length < 9 && router.canGoBack()) {
    await act(() => {
      router.back();
    });
    path.push(address());
  }
  return path;
}

const PAGES_ABOVE = [
  { above: ['/settings'], top: 'Settings' },
  { above: ['/settings', '/help'], top: 'Help' },
] as const;

const LINKS = [
  { link: '/library/7?q=1', heading: 'Item 7 q1' },
  { link: '/library?filter=open', heading: 'Library open' },
  { link: '/plans?q=1', heading: 'Plans q1' },
  { link: '/orders/history', heading: 'Order history' },
  { link: '/', heading: 'Today' },
] as const;

async function openAbove(pages: readonly Href[]): Promise<void> {
  for (const page of pages) {
    await act(() => {
      router.push(page);
    });
  }
}

describe.each(PAGES_ABOVE)('useOpenLink with $above above the tabs', ({ above, top }) => {
  it.each(LINKS)('opens $link in the same tabs', async ({ link, heading }) => {
    await startAt(link, heading);
    const afterColdStart = await backPath();
    await screen.unmount();

    await startAt('/', 'Today');
    await press('Open /plans', 'Plans');
    await openAbove(above);
    expect(screen.getAllByRole('header').at(-1)).toHaveTextContent(top);
    await follow(link, heading);
    expect(rootPages()).toEqual(['(tabs)']);
    expect(address()).toBe(link);
    expect(await backPath()).toEqual(afterColdStart);
  });

  it('keeps the state of the other tabs', async () => {
    await startAt('/', 'Today');
    await press('Open /library', 'Library');
    await press('Open /library/8', 'Item 8');
    await fireEvent.changeText(screen.getByLabelText('Draft'), 'a draft');
    await press('Open /plans', 'Plans');
    await openAbove(above);
    await follow('/orders', 'Orders');
    await tap('Section library');
    expect(address()).toBe('/library/8');
    expect(screen.getByLabelText('Draft')).toHaveProp('value', 'a draft');
  });

  it('puts the page above the start page that the section has open', async () => {
    await startAt('/library?filter=open', 'Library open');
    await press('Open /library/8', 'Item 8');
    await openAbove(above);
    await follow('/library/7', 'Item 7');
    expect(address()).toBe('/library/7');
    await press('Back', 'Library open');
    expect(router.canGoBack()).toBe(false);
  });
});

it.each([
  { above: ['/settings'], pages: ['(tabs)', 'help'] },
  { above: ['/settings', '/settings'], pages: ['(tabs)', 'settings', 'help'] },
] as const)(
  'useOpenLink replaces only the open page of $above with a page above the tabs',
  async (walk) => {
    await startAt('/', 'Today');
    await press('Open /plans', 'Plans');
    await openAbove(walk.above);
    await follow('/help', 'Help');
    expect(rootPages()).toEqual(walk.pages);
    expect((await backPath()).slice(-2)).toEqual(['/plans', '/']);
  },
);

it.each([
  { links: ['/library/7'] },
  { links: ['/library/8', '/library/7'] },
  { links: ['/plans?q=1', '/library/7'] },
] as const)(
  'useOpenLink opens the last of $links in tabs that still load below a page',
  async (walk) => {
    let finishLoading: () => void = () => undefined;
    const Tabs = expoRoutes['(tabs)/_layout']?.default ?? (() => null);
    function LoadingTabs() {
      const [isLoaded, setLoaded] = useState(false);
      useEffect(() => {
        finishLoading = () => {
          setLoaded(true);
        };
      }, []);
      return isLoaded ? <Tabs /> : null;
    }
    await start('/settings', 'Settings', {
      ...expoRoutes,
      _layout: { default: RootLayoutWithLinks, unstable_settings: { initialRouteName: '(tabs)' } },
      '(tabs)/_layout': { default: LoadingTabs },
    });
    expect(rootPages()).toEqual(['(tabs)', 'settings']);
    for (const link of walk.links) {
      await act(() => {
        openLink(link);
      });
    }
    await go(finishLoading, 'Item 7');
    expect(rootPages()).toEqual(['(tabs)']);
    await press('Back', 'Library');
    expect(router.canGoBack()).toBe(false);
  },
);

describe('useOpenLink with a page above a stack of one record', () => {
  it.each([
    { link: '/team/ada/rules', pages: ['team/[team]'] },
    { link: '/team/bob/rules', pages: ['team/[team]', 'team/[team]'] },
  ] as const)('$link leaves $pages in the root stack', async ({ link, pages }) => {
    await start('/team/ada', 'Team', {
      ...expoRoutes,
      _layout: { default: RootLayoutWithLinks },
      'team/[team]/_layout': { default: () => <Stack /> },
      'team/[team]/index': { default: () => <Text accessibilityRole="header">Team</Text> },
      'team/[team]/rules': { default: () => <Text accessibilityRole="header">Rules</Text> },
    });
    await openAbove(['/settings']);
    await follow(link, 'Rules');
    expect(address()).toBe(link);
    expect(rootPages()).toEqual(pages);
  });
});

describe('Expo Router alone', () => {
  it('adds a second tab navigator with push from a page above the tabs', async () => {
    await startAt('/', 'Today');
    await openAbove(['/settings', '/library/7']);
    expect(rootPages()).toEqual(['(tabs)', 'settings', '(tabs)']);
  });

  it('uses the same tabs with dismissTo, without the start page of the section', async () => {
    await startAt('/', 'Today');
    await openAbove(['/settings']);
    await go(() => {
      router.dismissTo('/library/7');
    }, 'Item 7');
    expect(rootPages()).toEqual(['(tabs)']);
    await tap('Back');
    expect(screen.getByRole('header')).toHaveTextContent('Today');
  });

  it('ignores dismissTo from a tab to another section', async () => {
    await startAt('/', 'Today');
    await go(() => {
      router.dismissTo('/library/7');
    }, 'Today');
    expect(address()).toBe('/');
  });
});
