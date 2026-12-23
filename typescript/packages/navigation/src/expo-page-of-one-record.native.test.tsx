import { act, fireEvent, screen } from '@testing-library/react-native';
import { Stack, Tabs, router, useLocalSearchParams, usePathname } from 'expo-router';
import { renderRouter } from 'expo-router/testing-library.js';
import { useState, type ReactElement, type ReactNode } from 'react';
import { Text, TextInput } from 'react-native';

import { fullTabHistory, pageOfOneRecord } from './expo-router.js';

type LinkListener = (event: { readonly url: string }) => void;
const mockLinkListeners = new Set<LinkListener>();
jest.mock('expo-linking', () => ({
  ...jest.requireActual<typeof import('expo-linking')>('expo-linking'),
  createURL: (path: string) => `app://${path}`,
  addEventListener: (_type: 'url', listener: LinkListener) => {
    mockLinkListeners.add(listener);
    return { remove: () => mockLinkListeners.delete(listener) };
  },
}));

interface NavigatorView {
  readonly children: ReactNode;
  readonly descriptors: Readonly<Record<string, { readonly options: { readonly title?: string } }>>;
  readonly state: { readonly index: number; readonly routes: readonly { readonly key: string }[] };
}

/** Shows the title that the front page has set, as the header of a native stack does. */
function withTitle({ children, descriptors, state }: NavigatorView): ReactElement {
  const front = state.routes[state.index]?.key ?? '';
  return (
    <>
      <Text testID="title">{descriptors[front]?.options.title}</Text>
      {children}
    </>
  );
}

function Page(): ReactElement {
  const params = JSON.stringify(useLocalSearchParams());
  const [draft, setDraft] = useState('');
  return (
    <>
      <Stack.Screen options={{ title: `Title of ${params}` }} />
      <Text testID="path">{usePathname()}</Text>
      <Text testID="params">{params}</Text>
      <TextInput testID="draft" value={draft} onChangeText={setDraft} />
    </>
  );
}

const RootLayout = () => <Stack layout={withTitle} screenLayout={pageOfOneRecord} />;
const TabLayout = () => (
  <Tabs
    backBehavior="fullHistory"
    UNSTABLE_router={fullTabHistory}
    layout={withTitle}
    screenLayout={pageOfOneRecord}
  />
);
const SectionLayout = () => <Stack layout={withTitle} screenLayout={pageOfOneRecord} />;
const FlowLayout = () => (
  <Stack
    layout={withTitle}
    screenLayout={(page) => (page.route.name === '[step]' ? page.children : pageOfOneRecord(page))}
  />
);

const routes = {
  _layout: RootLayout,
  about: Page,
  'things/[id]': Page,
  '(tabs)/_layout': TabLayout,
  '(tabs)/index': Page,
  '(tabs)/notes/[id]': Page,
  '(tabs)/lists/_layout': {
    default: SectionLayout,
    unstable_settings: { initialRouteName: 'index' },
  },
  '(tabs)/lists/index': Page,
  '(tabs)/lists/[id]': Page,
  '(tabs)/lists/files/[...path]': Page,
  'setup/_layout': FlowLayout,
  'setup/[step]': Page,
  'setup/notes/[id]': Page,
  'groups/[group]/_layout': SectionLayout,
  'groups/[group]/members/[id]': Page,
};

function front(id: string) {
  const element = screen.getAllByTestId(id).at(-1);
  if (element === undefined) throw new Error(`No ${id} on the screen.`);
  return element;
}

const followLink = (path: string) => {
  for (const listener of mockLinkListeners) listener({ url: `app://${path}` });
};

async function openWithDraft(path: string): Promise<void> {
  await renderRouter(routes, { initialUrl: path });
  expect(front('path')).toHaveTextContent(path);
  await fireEvent.changeText(front('draft'), 'typed');
  expect(front('draft')).toHaveDisplayValue('typed');
}

function expectNewPage(path: string): void {
  expect(front('path')).toHaveTextContent(path);
  expect(front('draft')).toHaveDisplayValue('');
  expect(front('title')).toHaveTextContent(`Title of ${String(front('params').props['children'])}`);
}

const MOVES = [
  { place: 'the stack of a section', from: '/lists/1', to: '/lists/2' },
  { place: 'a path of several parts', from: '/lists/files/a/b', to: '/lists/files/a/c' },
  { place: 'the tabs', from: '/notes/1', to: '/notes/2' },
  { place: 'a folder of a record', from: '/groups/1/members/1', to: '/groups/1/members/2' },
  { place: 'another folder', from: '/groups/1/members/1', to: '/groups/2/members/1' },
  { place: 'the root stack', from: '/things/1', to: '/things/2' },
];

describe('pageOfOneRecord', () => {
  it.each(MOVES)(
    'drops the draft when a link opens another record in $place',
    async ({ from, to }) => {
      await openWithDraft(from);
      await act(() => {
        followLink(to);
      });
      expectNewPage(to);
    },
  );

  it.each([
    { from: '/lists/1', over: '/lists/files/a', to: '/lists/2' },
    { from: '/things/1', over: '/about', to: '/things/2' },
  ] as const)('drops the draft of $from when $over closes to $to', async ({ from, over, to }) => {
    await openWithDraft(from);
    await act(() => {
      router.push(over);
    });
    await act(() => {
      router.dismissTo(to);
    });
    expectNewPage(to);
  });

  it.each(MOVES)('keeps the draft when only the query changes, in $place', async ({ from }) => {
    await openWithDraft(from);
    await act(() => {
      followLink(`${from}?hint=link`);
    });
    expect(front('params')).toHaveTextContent(/"hint":"link"/);
    expect(front('draft')).toHaveDisplayValue('typed');
    await act(() => {
      router.setParams({ hint: 'page' });
    });
    expect(front('params')).toHaveTextContent(/"hint":"page"/);
    expect(front('draft')).toHaveDisplayValue('typed');
  });

  it('keeps the state of a flow that the navigator leaves out', async () => {
    await openWithDraft('/setup/1');
    await act(() => {
      followLink('/setup/2');
    });
    expect(front('path')).toHaveTextContent('/setup/2');
    expect(front('draft')).toHaveDisplayValue('typed');
  });

  it('drops the draft of a page beside such a flow', async () => {
    await openWithDraft('/setup/notes/1');
    await act(() => {
      followLink('/setup/notes/2');
    });
    expectNewPage('/setup/notes/2');
  });

  it.each([
    { path: '/lists/a%20b', id: 'a b' },
    { path: '/lists/1', id: 1 },
  ])('keeps the draft when the link names $path again', async ({ path, id }) => {
    await renderRouter(routes, { initialUrl: '/lists' });
    await act(() => {
      router.push({ pathname: '/lists/[id]', params: { id } });
    });
    await fireEvent.changeText(front('draft'), 'typed');
    await act(() => {
      followLink(path);
    });
    expect(front('draft')).toHaveDisplayValue('typed');
  });
});
