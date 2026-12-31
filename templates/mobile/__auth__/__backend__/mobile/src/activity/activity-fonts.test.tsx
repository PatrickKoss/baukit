import { act, cleanup, fireEvent, screen } from '@testing-library/react-native';
import { Stack } from 'expo-router';
import { renderRouter } from 'expo-router/testing-library';

import ActivityRoute from '../../app/settings/activity';
import { initializeI18n } from '../localization/i18n';
import { activityAnswer, type SentEntry } from '../test/activity-api';
import { FakeApi, TOKEN } from '../test/permissions-api';
import { textsWithoutFont } from '../test/text-fonts';

jest.mock('../text-faces', () => ({
  textFaces:
    jest.requireActual<typeof import('../test/text-fonts')>('../test/text-fonts').TEST_TEXT_FACES,
}));

const mockFetch = jest.fn<unknown, unknown[]>();
jest.mock('../api', () => ({
  apiFetch: Object.assign((...request: unknown[]) => mockFetch(...request), { accountBound: true }),
}));
jest.mock('../auth', () => ({
  authClient: { session: () => ({ accessToken: 'alice' }) },
  useAuth: () => ({ subject: 'alice' }),
}));
jest.mock('../theme', () => {
  const theme = jest.requireActual<typeof import('../theme')>('../theme');
  return { ...theme, useTheme: () => ({ theme: theme.createTheme('light') }) };
});

import { confirmApiSession } from '../api-session';

const ENTRIES: readonly SentEntry[] = [
  {
    id: 'mine',
    occurredAt: new Date().toISOString(),
    action: 'item.created',
    outcome: 'succeeded',
    actor: { kind: 'self' },
    via: { kind: 'session' },
    target: { kind: 'item', id: 'item-1', label: 'SHOPPING' },
    count: 1,
  },
];

const app = {
  _layout: () => <Stack />,
  index: () => null,
  'settings/activity': ActivityRoute,
};

afterEach(async () => {
  await cleanup();
});

it('applies textFaces to every text on the activity page', async () => {
  await initializeI18n('en');
  await act(() => {
    confirmApiSession({ accessToken: 'alice', profileId: 'alice' });
  });
  const api = new FakeApi();
  api.set('GET /me/activity', activityAnswer(ENTRIES));
  mockFetch.mockImplementation((...request) =>
    api.fetch(...(request as Parameters<FakeApi['fetch']>)),
  );

  await renderRouter(app, { initialUrl: '/settings/activity' });
  await screen.findByTestId('activity-mine');
  await fireEvent.press(screen.getByRole('button', { name: 'Show filters' }));
  await screen.findByRole('radio', { name: TOKEN.name });
  expect(textsWithoutFont(screen.toJSON())).toEqual([]);
});
