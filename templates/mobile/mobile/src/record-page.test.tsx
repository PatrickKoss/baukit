import { useState, type PropsWithChildren, type ReactElement } from 'react';
import { Text, TextInput } from 'react-native';
import { act, fireEvent, screen } from '@testing-library/react-native';
import { {% if context.auth_enabled %}Stack{% else %}router{% endif %}, useLocalSearchParams, usePathname{% if not context.auth_enabled %}, type Href{% endif %} } from 'expo-router';
import { renderRouter } from 'expo-router/testing-library';

const mockLinkListeners = new Set<(event: { url: string }) => void>();
jest.mock('expo-linking', () => ({
  ...jest.requireActual<typeof import('expo-linking')>('expo-linking'),
  createURL: (path: string) => `app://${path}`,
  addEventListener: (_type: 'url', listener: (event: { url: string }) => void) => {
    mockLinkListeners.add(listener);
    return { remove: () => mockLinkListeners.delete(listener) };
  },
}));
jest.mock('./theme', () => {
  const theme = jest.requireActual<typeof import('./theme')>('./theme');
  return { ...theme, useTheme: () => ({ theme: theme.createTheme('light') }) };
});
{% if context.auth_enabled %}jest.mock('./auth', () => ({ useAuth: () => ({ signOut: jest.fn() }) }));
{% else %}jest.mock('./api', () => ({ telemetry: { captureError: jest.fn() } }));
{% endif %}jest.mock('./app-shell', () => ({
  AppShell: ({ children }: PropsWithChildren) => children,
  useAppPreferences: () => ({ resetPreferenceIdentity: jest.fn() }),
}));

{% if not context.auth_enabled %}import RootLayout from '../app/_layout';
{% endif %}import TabLayout from '../app/(tabs)/_layout';
import * as workspace from '../app/(tabs)/workspace/_layout';
import { initializeI18n } from './localization/i18n';

function RecordPage(): ReactElement {
  const { hint } = useLocalSearchParams();
  const [draft, setDraft] = useState('');
  return (
    <>
      <Text testID="address">{[usePathname(), hint].filter(Boolean).join(' ')}</Text>
      <TextInput
        accessibilityLabel="Note"
        accessibilityHint="Belongs to one record"
        value={draft}
        onChangeText={setDraft}
      />
    </>
  );
}

const app = {
  _layout: {% if context.auth_enabled %}Stack{% else %}RootLayout{% endif %},
  'items/[id]': RecordPage,
  terms: RecordPage,
  '(tabs)/_layout': TabLayout,
  '(tabs)/index': RecordPage,
  '(tabs)/notes/[id]': RecordPage,
  '(tabs)/settings': RecordPage,
{% if context.auth_enabled %}  '(tabs)/profile': RecordPage,
{% endif %}  '(tabs)/workspace/_layout': workspace,
  '(tabs)/workspace/items': RecordPage,
  '(tabs)/workspace/[id]': RecordPage,
};

function followLink(path: string): Promise<void> {
  return act(() => {
    for (const listener of mockLinkListeners) listener({ url: `app://${path}` });
  });
}

async function openWithDraft(path: string): Promise<void> {
  await renderRouter(app, { initialUrl: path });
  await fireEvent.changeText(screen.getByLabelText('Note'), 'typed for one');
  expect(screen.getByLabelText('Note')).toHaveDisplayValue('typed for one');
}

beforeEach(async () => {
  await initializeI18n('en');
});

it.each(['/workspace', '/notes'])(
  'drops the draft when a link opens another record in %s',
  async (path) => {
    await openWithDraft(`${path}/1`);
    await followLink(`${path}/2`);
    expect(screen.getByTestId('address')).toHaveTextContent(`${path}/2`);
    expect(screen.getByLabelText('Note')).toHaveDisplayValue('');
  },
);

it.each(['/workspace', '/notes'])(
  'keeps the draft when a link changes only the query in %s',
  async (path) => {
    await openWithDraft(`${path}/1`);
    await followLink(`${path}/1?hint=link`);
    expect(screen.getByTestId('address')).toHaveTextContent(`${path}/1 link`);
    expect(screen.getByLabelText('Note')).toHaveDisplayValue('typed for one');
  },
);
{% if not context.auth_enabled %}
it('drops the draft when a page above the tabs closes to another record', async () => {
  await openWithDraft('/items/1');
  await act(() => {
    router.push('/terms' as Href);
  });
  await act(() => {
    router.dismissTo('/items/2' as Href);
  });
  expect(screen.getByTestId('address')).toHaveTextContent('/items/2');
  expect(screen.getByLabelText('Note')).toHaveDisplayValue('');
});
{% endif %}