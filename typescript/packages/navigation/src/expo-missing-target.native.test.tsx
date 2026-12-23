import { Stack } from 'expo-router';
import { Pressable, Text, View } from 'react-native';

import { useGoBack, useGoUp } from './expo-router.js';
import { press, start, tap } from './test-support/expo-native.js';

function Page({
  name,
  target = '/',
}: {
  readonly name: string;
  readonly target?: '/' | '/sign-in';
}) {
  const goBack = useGoBack(target);
  const goUp = useGoUp(target);
  return (
    <View>
      <Text accessibilityRole="header">{name}</Text>
      <Pressable accessibilityLabel="Back" onPress={goBack} />
      <Pressable accessibilityLabel="Up" onPress={goUp} />
    </View>
  );
}

function appWith(signedIn: boolean) {
  return {
    _layout: {
      default: () => (
        <Stack screenOptions={{ headerShown: false }}>
          <Stack.Protected guard={!signedIn}>
            <Stack.Screen name="(auth)" />
          </Stack.Protected>
          <Stack.Protected guard={signedIn}>
            <Stack.Screen name="(tabs)" />
          </Stack.Protected>
        </Stack>
      ),
    },
    '(auth)/_layout': { default: () => <Stack /> },
    '(auth)/sign-in': { default: () => <Page name="Sign in" /> },
    '(tabs)/_layout': { default: () => <Stack /> },
    '(tabs)/index': { default: () => <Page name="Today" /> },
    legal: { default: () => <Page name="Legal" /> },
    'legal-for-all': {
      default: () => <Page name="Legal" target={signedIn ? '/' : '/sign-in'} />,
    },
    '+not-found': { default: () => <Page name="Not found" /> },
  };
}

afterEach(() => {
  jest.restoreAllMocks();
});

const BUTTONS = [
  { button: 'Back', hook: 'useGoBack' },
  { button: 'Up', hook: 'useGoUp' },
];

describe.each(BUTTONS)('$hook with a destination behind a route guard', ({ button, hook }) => {
  it.each([
    ['/legal', 'Legal'],
    ['/nowhere', 'Not found'],
  ])('fails on %s while signed out and names the guard', async (url, heading) => {
    await start(url, heading, appWith(false));
    await expect(tap(button)).rejects.toThrow(`${hook}: a route guard hides "/"`);
  });

  it('arrives at the sign-in page with a destination for each state', async () => {
    await start('/legal-for-all', 'Legal', appWith(false));
    await press(button, 'Sign in');
  });

  it.each([
    ['/legal', 'Legal'],
    ['/legal-for-all', 'Legal'],
    ['/nowhere', 'Not found'],
  ])('opens it from %s while signed in', async (url, heading) => {
    await start(url, heading, appWith(true));
    await press(button, 'Today');
  });

  it('leaves the page open in a production build', async () => {
    await start('/legal', 'Legal', appWith(false));
    jest.replaceProperty(process, 'env', { ...process.env, NODE_ENV: 'production' });
    await press(button, 'Legal');
  });
});
