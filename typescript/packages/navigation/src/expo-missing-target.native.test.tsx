import { render } from '@testing-library/react-native';
import { Stack, Tabs } from 'expo-router';
import { createContext, useContext, useState } from 'react';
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

it('useGoUp does not fail on a page that a test renders before any route tree exists', async () => {
  await render(<Page name="Legal" />);
  await press('Up', 'Legal');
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

const SwitchAccount = createContext<() => void>(() => undefined);

function appThatSwitches(startsSignedIn: boolean, target: '/' | '/sign-in') {
  function Layout() {
    const [signedIn, setSignedIn] = useState(startsSignedIn);
    return (
      <SwitchAccount
        value={() => {
          setSignedIn((current) => !current);
        }}
      >
        <Stack screenOptions={{ headerShown: false }}>
          <Stack.Protected guard={!signedIn}>
            <Stack.Screen name="(auth)" />
          </Stack.Protected>
          <Stack.Protected guard={signedIn}>
            <Stack.Screen name="(tabs)" />
          </Stack.Protected>
        </Stack>
      </SwitchAccount>
    );
  }
  function Legal() {
    const switchAccount = useContext(SwitchAccount);
    const goBack = useGoBack(target);
    const goUp = useGoUp(target);
    const after = (go: () => void) => () => {
      switchAccount();
      go();
    };
    return (
      <View>
        <Text accessibilityRole="header">Legal</Text>
        <Pressable accessibilityLabel="Back" onPress={after(goBack)} />
        <Pressable accessibilityLabel="Up" onPress={after(goUp)} />
      </View>
    );
  }
  return { ...appWith(startsSignedIn), _layout: { default: Layout }, legal: { default: Legal } };
}

describe.each(BUTTONS)('$hook in a press that also changes the guard', ({ button, hook }) => {
  it('arrives at a destination that the sign-in opens', async () => {
    await start('/legal', 'Legal', appThatSwitches(false, '/'));
    await press(button, 'Today');
  });

  it('arrives at a destination that the sign-out opens', async () => {
    await start('/legal', 'Legal', appThatSwitches(true, '/sign-in'));
    await press(button, 'Sign in');
  });

  it('fails for a destination that the sign-out hides', async () => {
    await start('/legal', 'Legal', appThatSwitches(true, '/'));
    await expect(tap(button)).rejects.toThrow(`${hook}: a route guard hides "/"`);
  });
});

describe.each(BUTTONS)(
  '$hook with a destination in a navigator that is not mounted',
  ({ button }) => {
    function Notes() {
      const goBack = useGoBack('/settings/profile');
      const goUp = useGoUp('/settings/profile');
      return (
        <View>
          <Text accessibilityRole="header">Notes</Text>
          <Pressable accessibilityLabel="Back" onPress={goBack} />
          <Pressable accessibilityLabel="Up" onPress={goUp} />
        </View>
      );
    }
    const app = (open: boolean) => ({
      _layout: { default: () => <Tabs screenOptions={{ headerShown: false }} /> },
      index: { default: Notes },
      'settings/_layout': {
        default: () => (
          <Stack>
            <Stack.Screen name="index" />
            <Stack.Protected guard={open}>
              <Stack.Screen name="profile" />
            </Stack.Protected>
          </Stack>
        ),
      },
      'settings/index': { default: () => <Page name="Settings" /> },
      'settings/profile': { default: () => <Page name="Profile" /> },
    });

    it('opens it', async () => {
      await start('/', 'Notes', app(true));
      await press(button, 'Profile');
    });

    it('does not fail when a guard in there hides it', async () => {
      await start('/', 'Notes', app(false));
      await press(button, 'Settings');
    });
  },
);
