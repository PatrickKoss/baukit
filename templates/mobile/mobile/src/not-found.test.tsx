import { fireEvent, screen } from '@testing-library/react-native';
import { Stack } from 'expo-router';
import { renderRouter } from 'expo-router/testing-library';
import { Text } from 'react-native';

import NotFoundScreen from '../app/+not-found';
import { initializeI18n } from './localization/i18n';

{% if context.auth_enabled %}let mockAccessToken: string | undefined;

jest.mock('./auth', () => ({ useAuth: () => ({ accessToken: mockAccessToken }) }));
{% endif %}jest.mock('./theme', () => {
  const theme = jest.requireActual<typeof import('./theme')>('./theme');
  return { ...theme, useTheme: () => ({ theme: theme.createTheme('light') }) };
});

const hiddenHeader = { headerShown: false };

function RootLayout() {
  return (
    <Stack screenOptions={hiddenHeader}>
{% if context.auth_enabled %}      <Stack.Protected guard={mockAccessToken === undefined}>
        <Stack.Screen name="(auth)" />
      </Stack.Protected>
      <Stack.Protected guard={mockAccessToken !== undefined}>
        <Stack.Screen name="(tabs)" />
      </Stack.Protected>
{% else %}      <Stack.Screen name="(tabs)" />
{% endif %}    </Stack>
  );
}

const GroupLayout = () => <Stack screenOptions={hiddenHeader} />;

async function leaveUnknownAddress(): Promise<void> {
  await renderRouter(
    {
      _layout: RootLayout,
      '(tabs)/_layout': GroupLayout,
      '(tabs)/index': () => <Text>Start screen</Text>,
{% if context.auth_enabled %}      '(auth)/_layout': GroupLayout,
      '(auth)/sign-in': () => <Text>Sign-in screen</Text>,
{% endif %}      '+not-found': NotFoundScreen,
    },
    { initialUrl: '/no-such-page' },
  );
  expect(screen.getByRole('header', { name: 'Page not found' })).toBeOnTheScreen();
  await fireEvent.press(screen.getByRole('button', { name: 'Go to the start page' }));
}

beforeEach(async () => {
  await initializeI18n('en');
});

{% if context.auth_enabled %}it('leads from an unknown address to the sign-in screen when signed out', async () => {
  mockAccessToken = undefined;
  await leaveUnknownAddress();
  expect(screen.getByText('Sign-in screen')).toBeOnTheScreen();
});

it('leads from an unknown address to the start screen when signed in', async () => {
  mockAccessToken = 'token';
  await leaveUnknownAddress();
  expect(screen.getByText('Start screen')).toBeOnTheScreen();
});
{% else %}it('leads from an unknown address to the start screen', async () => {
  await leaveUnknownAddress();
  expect(screen.getByText('Start screen')).toBeOnTheScreen();
});
{% endif %}