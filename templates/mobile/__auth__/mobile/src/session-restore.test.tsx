import { useEffect, useState, type ReactElement } from 'react';
import { Text } from 'react-native';
import { act, screen } from '@testing-library/react-native';
import { router, Stack, useLocalSearchParams } from 'expo-router';
import { renderRouter } from 'expo-router/testing-library';

import { redirectSystemPath } from '../app/+native-intent';
import { useSignInReturn } from './sign-in-return';

interface RestoredSession {
  readonly signedIn: boolean;
  readonly ready: boolean;
}

const screenOptions = { headerShown: false };

function LinkedScreen(): ReactElement {
  const { code } = useLocalSearchParams();
  return <Text>{`Linked with ${String(code)}`}</Text>;
}

async function openApp(initialUrl: string, os: 'native' | 'web' = 'native') {
  if (os === 'native') redirectSystemPath({ path: initialUrl, initial: true });
  let restore: (next: RestoredSession) => void = () => undefined;
  function Layout(): ReactElement {
    const [session, setSession] = useState<RestoredSession>({ signedIn: false, ready: false });
    useEffect(() => {
      restore = setSession;
    }, []);
    useSignInReturn(session.signedIn, session.ready);
    return (
      <Stack screenOptions={screenOptions}>
        <Stack.Protected guard={!session.signedIn}>
          <Stack.Screen name="(auth)/sign-in" />
        </Stack.Protected>
        <Stack.Protected guard={session.signedIn}>
          <Stack.Screen name="index" />
          <Stack.Screen name="delete-profile" />
          <Stack.Screen name="profile" />
        </Stack.Protected>
        <Stack.Screen name="linked" />
      </Stack>
    );
  }
  await renderRouter(
    {
      _layout: Layout,
      index: () => <Text>Start screen</Text>,
      '(auth)/sign-in': () => <Text>Sign-in screen</Text>,
      'delete-profile': () => <Text>Delete profile screen</Text>,
      profile: () => <Text>Profile screen</Text>,
      linked: LinkedScreen,
    },
    { initialUrl },
  );
  return {
    restore: (next: RestoredSession) =>
      act(() => {
        restore(next);
      }),
    restoreAndOpenProfile: () =>
      act(() => {
        restore({ signedIn: true, ready: true });
        router.push('/profile');
      }),
  };
}

it('stays on the opened screen when the app restores the session', async () => {
  const app = await openApp('/delete-profile');
  await app.restore({ signedIn: true, ready: true });
  expect(await screen.findByText('Delete profile screen')).toBeOnTheScreen();
});

it('keeps the query of a screen that needs no session while the session comes back', async () => {
  const app = await openApp('/linked?code=one');
  await app.restore({ signedIn: true, ready: true });
  expect(await screen.findByText('Linked with one')).toBeOnTheScreen();
});

it.each([
  ['native', '/delete-profile', 'Delete profile screen'],
  ['native', '/', 'Start screen'],
  ['web', '/delete-profile', 'Start screen'],
] as const)('%s: a later sign-in after a start with %s opens the %s', async (os, url, text) => {
  const app = await openApp(url, os);
  await app.restore({ signedIn: false, ready: true });
  await app.restore({ signedIn: true, ready: true });
  expect(await screen.findByText(text)).toBeOnTheScreen();
});

it('leaves a screen that opened together with the session', async () => {
  const app = await openApp('/');
  await app.restoreAndOpenProfile();
  expect(await screen.findByText('Profile screen')).toBeOnTheScreen();
});
