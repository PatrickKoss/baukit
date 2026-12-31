import { act, cleanup, fireEvent, screen, within } from '@testing-library/react-native';
import { Stack } from 'expo-router';
import { renderRouter } from 'expo-router/testing-library';

import PermissionsRoute from '../../app/settings/permissions';
import { initializeI18n } from '../localization/i18n';
import { AGENT, FakeApi, SECRET, TOKEN } from '../test/permissions-api';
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
jest.mock('expo-clipboard', () => ({ setStringAsync: jest.fn(() => Promise.resolve(true)) }));

import { confirmApiSession } from '../api-session';

const app = {
  _layout: () => <Stack />,
  index: () => null,
  'settings/permissions': PermissionsRoute,
};

afterEach(async () => {
  await cleanup();
});

it('applies textFaces to every text on the permissions page, create-token dialog and created token', async () => {
  await initializeI18n('en');
  await act(() => {
    confirmApiSession({ accessToken: 'alice', profileId: 'alice' });
  });
  const api = new FakeApi();
  mockFetch.mockImplementation((...request) =>
    api.fetch(...(request as Parameters<FakeApi['fetch']>)),
  );

  await renderRouter(app, { initialUrl: '/settings/permissions' });
  await screen.findByRole('button', { name: 'New token' });
  await screen.findByRole('header', { name: AGENT.label });
  await screen.findByRole('header', { name: TOKEN.name });
  expect(textsWithoutFont(screen.toJSON())).toEqual([]);

  await fireEvent.press(screen.getByRole('button', { name: 'New token' }));
  await fireEvent(screen.getByTestId('dialog'), 'show');
  expect(textsWithoutFont(screen.toJSON())).toEqual([]);

  const dialog = within(screen.getByTestId('dialog'));
  await fireEvent.changeText(dialog.getByLabelText('Token name'), TOKEN.name);
  await fireEvent.press(dialog.getByRole('button', { name: 'Create token' }));
  await screen.findByText(SECRET);
  expect(textsWithoutFont(screen.toJSON())).toEqual([]);
});
