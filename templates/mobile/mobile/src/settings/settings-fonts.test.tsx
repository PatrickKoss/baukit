import { render, screen } from '@testing-library/react-native';

import { defaultAppPreferences } from '../app-preferences';
import { initializeI18n } from '../localization/i18n';
import { textsWithoutFont } from '../test/text-fonts';
import { AppThemeProvider } from '../theme';

jest.mock('../text-faces', () => ({
  textFaces:
    jest.requireActual<typeof import('../test/text-fonts')>('../test/text-fonts').TEST_TEXT_FACES,
}));
jest.mock('expo-constants', () => ({
  __esModule: true,
  default: {
    expoConfig: {
      version: '1.0.0',
      extra: { legal: { imprint: 'https://example.test/imprint' } },
    },
  },
}));
jest.mock('../app-shell', () => {
  const { defaultAppPreferences: prefs } =
    jest.requireActual<typeof import('../app-preferences')>('../app-preferences');
  return {
    useAnalyticsConsent: () => ({
      analytics: undefined,
      consent: 'unknown',
      setConsent: jest.fn(() => Promise.resolve()),
    }),
    useAppPreferences: () => ({
      preferences: prefs,
      resetPreferenceIdentity: () => Promise.resolve(),
      updatePreferences: jest.fn(() => Promise.resolve(prefs)),
    }),
  };
});

import { SettingsScreen } from './settings-screen';

it('applies textFaces to every text on the settings page', async () => {
  await initializeI18n('en');
  await render(
    <AppThemeProvider
      appearance={defaultAppPreferences}
      persistAppearance={() => Promise.resolve()}
    >
      <SettingsScreen />
    </AppThemeProvider>,
  );
  expect(textsWithoutFont(screen.toJSON())).toEqual([]);
});
