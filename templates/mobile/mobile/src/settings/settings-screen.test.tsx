import { useState, type ReactElement } from 'react';
import { NavigationBar } from 'expo-navigation-bar';
import { PixelRatio, Platform } from 'react-native';
import { act, fireEvent, render, screen, within } from '@testing-library/react-native';
import type { AppearanceValues } from '@baukit/preferences-core';
import { checkSettingsGroups, type SettingsApp } from '@baukit/preferences-core/settings';

import packageJson from '../../package.json';
import { defaultAppPreferences, type AppPreferences } from '../app-preferences';
import { initializeI18n } from '../localization/i18n';
import { AppThemeProvider } from '../theme';

jest.mock('expo-constants', () => ({
  __esModule: true,
  default: {
    expoConfig: {
      version: jest.requireActual<{ version: string }>('../../package.json').version,
      extra: { legal: { imprint: 'https://example.test/imprint', terms: '' } },
    },
  },
}));
jest.mock('../app-shell', () => ({
  useAnalyticsConsent: jest.fn(),
  useAppPreferences: jest.fn(),
}));

import { useAnalyticsConsent, useAppPreferences, type AnalyticsConsent } from '../app-shell';
import { SettingsScreen } from './settings-screen';

/** What this app does. The test requires a group for each line that is true. */
const APP: SettingsApp = { notifies: false, connects: {% if context.backend and context.auth_enabled %}true{% else %}false{% endif %}, syncs: false };

const save = jest.fn<Promise<AppPreferences>, [Partial<AppPreferences>]>();
const setConsent = jest.fn(() => Promise.resolve());

function Settings({
  account = {},
}: {
  readonly account?: Partial<AnalyticsConsent>;
}): ReactElement {
  const [preferences, setPreferences] = useState(defaultAppPreferences);
  const update = async (patch: Partial<AppPreferences>): Promise<AppPreferences> => {
    await save(patch);
    const next = { ...preferences, ...patch };
    setPreferences(next);
    return next;
  };
  const shell = {
    analytics: undefined,
    consent: preferences.analyticsConsent,
    preferences,
    resetPreferenceIdentity: () => Promise.resolve(),
    setConsent,
    updatePreferences: update,
    ...account,
  };
  jest.mocked(useAppPreferences).mockReturnValue(shell);
  jest.mocked(useAnalyticsConsent).mockReturnValue(shell);
  return (
    <AppThemeProvider
      appearance={preferences}
      persistAppearance={async (patch: Partial<AppearanceValues>) => {
        await update(patch);
      }}
    >
      <SettingsScreen />
    </AppThemeProvider>
  );
}

beforeEach(async () => {
  await initializeI18n('en');
  save.mockReset();
  save.mockResolvedValue(defaultAppPreferences);
});
afterEach(async () => {
  jest.restoreAllMocks();
  await act(() => initializeI18n('en'));
});

it.each(['en', 'de'] as const)(
  'shows the groups of the settings contract in %s',
  async (locale) => {
    await initializeI18n(locale);
    await render(<Settings />);
    const groups = screen.getAllByTestId(/^settings-/u).map((group) => {
      const testId: unknown = group.props['testID'];
      return {
        id: String(testId).replace('settings-', ''),
        label: within(group).getByRole('header').children.map(String).join(''),
      };
    });
    expect(checkSettingsGroups({ app: APP, locale, groups })).toEqual([]);
  },
);

it.each([
  ['Light', { mode: 'light' }],
  ['Deutsch', { language: 'de' }],
])('saves %s at once and marks it', async (name, patch) => {
  await render(<Settings />);
  await fireEvent.press(screen.getByRole('radio', { name }));
  expect(save).toHaveBeenCalledWith(patch);
  expect(screen.getByRole('radio', { name })).toBeChecked();
});

it('saves the primary and the secondary color separately', async () => {
  await render(<Settings />);
  const [primary, secondary] = screen.getAllByRole('radio', { name: 'Plum' });
  if (primary === undefined || secondary === undefined) throw new Error('A color list is missing.');
  await fireEvent.press(primary);
  await fireEvent.press(secondary);
  expect(save.mock.calls).toEqual([[{ primary: 'plum' }], [{ secondary: 'plum' }]]);
});

it('says that saving failed without the cause and clears it on the next attempt', async () => {
  save.mockRejectedValueOnce(new Error('disk I/O error'));
  await render(<Settings />);
  await fireEvent.press(screen.getByRole('radio', { name: 'Dark' }));
  expect(await screen.findByText('Could not save your choice. Try again.')).toBeOnTheScreen();
  expect(screen.queryByText(/disk/u)).toBeNull();
  expect(screen.getByRole('radio', { name: 'Dark' })).not.toBeChecked();

  await fireEvent.press(screen.getByRole('radio', { name: 'Dark' }));
  expect(screen.queryByText('Could not save your choice. Try again.')).toBeNull();
  expect(screen.getByRole('radio', { name: 'Dark' })).toBeChecked();
});

it('asks for usage analytics in the privacy group', async () => {
  await render(<Settings />);
  const privacy = within(screen.getByTestId('settings-privacy'));
  await fireEvent.press(privacy.getByRole('button', { name: 'Deny' }));
  expect(setConsent).toHaveBeenCalledWith('denied');
});

it('keeps the analytics text whole on Android with an enlarged font size', async () => {
  jest.replaceProperty(Platform, 'OS', 'android');
  jest.spyOn(NavigationBar, 'setStyle').mockImplementation(() => undefined);
  jest.spyOn(PixelRatio, 'getFontScale').mockReturnValue(1.5);
  const account = { loading: true };
  await render(<Settings account={account} />);
  expect(screen.getByText('Loading your choice…')).toHaveStyle({ lineHeight: undefined });
});

it('shows no analytics choice while the choice of the account loads', async () => {
  const account = { loading: true };
  await render(<Settings account={account} />);
  const privacy = within(screen.getByTestId('settings-privacy'));
  expect(privacy.getByText('Loading your choice…')).toBeOnTheScreen();
  expect(privacy.queryByText(/You have not chosen yet/u)).toBeNull();
});

it('offers to read the choice of the account again after a failure', async () => {
  const refresh = jest.fn();
  const account = { notice: 'not_saved', refresh } as const;
  await render(<Settings account={account} />);
  const privacy = within(screen.getByTestId('settings-privacy'));
  expect(privacy.getByText('We could not confirm your choice with the server.')).toBeOnTheScreen();
  expect(privacy.queryByText(/You have not chosen yet/u)).toBeNull();
  await fireEvent.press(privacy.getByRole('button', { name: 'Check again' }));
  expect(refresh).toHaveBeenCalledTimes(1);
});

it('shows the version of the build, only configured legal pages and no sign out', async () => {
  await render(<Settings />);
  expect(screen.getByText(`Version ${packageJson.version}`)).toBeOnTheScreen();
  expect(screen.getByRole('link', { name: 'Imprint' })).toBeOnTheScreen();
  expect(screen.queryByRole('link', { name: 'Terms of use' })).toBeNull();
  expect(screen.queryByRole('button', { name: 'Sign out' })).toBeNull();
});
