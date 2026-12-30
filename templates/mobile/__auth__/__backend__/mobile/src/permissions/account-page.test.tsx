import type { ReactElement } from 'react';
import { StyleSheet, Text } from 'react-native';
import { cleanup, screen } from '@testing-library/react-native';
import { Stack } from 'expo-router';
import { renderRouter } from 'expo-router/testing-library';
import { SafeAreaInsetsContext } from 'react-native-safe-area-context';

import { initializeI18n } from '../localization/i18n';
import { createTheme } from '../theme';
import { AccountPage } from './account-page';

jest.mock('../api-session', () => ({ useApiSessionSubject: () => 'alice' }));
jest.mock('../auth', () => ({ useAuth: () => ({ subject: 'alice' }) }));
jest.mock('../theme', () => {
  const theme = jest.requireActual<typeof import('../theme')>('../theme');
  return { ...theme, useTheme: () => ({ theme: theme.createTheme('light') }) };
});

const INSETS = { top: 48, bottom: 24, left: 0, right: 0 };

function Page(): ReactElement {
  return (
    <SafeAreaInsetsContext.Provider value={INSETS}>
      <AccountPage intro="Intro" title="Activity">
        <Text>Field</Text>
      </AccountPage>
    </SafeAreaInsetsContext.Provider>
  );
}

beforeEach(async () => {
  await initializeI18n('en');
  await renderRouter({ _layout: () => <Stack />, index: Page }, { initialUrl: '/' });
});
afterEach(cleanup);

it('ends above the navigation bar', () => {
  expect(screen.getByTestId('account-page')).toHaveStyle({
    backgroundColor: createTheme('light').color.background,
    flex: 1,
    paddingBottom: INSETS.bottom,
  });
});

it('takes the first tap on a button while the keyboard is open', () => {
  const { props } = screen.getByTestId('account-page-scroll');
  expect(props['automaticallyAdjustKeyboardInsets']).toBe(true);
  expect(props['keyboardShouldPersistTaps']).toBe('handled');
  expect(StyleSheet.flatten(props['contentContainerStyle'] as object)).toMatchObject({
    padding: createTheme('light').space.large,
  });
});
