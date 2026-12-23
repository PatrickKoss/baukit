import { useEffect, useState, type ReactElement } from 'react';
import { Text, TextInput } from 'react-native';
import { act, fireEvent, screen } from '@testing-library/react-native';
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

async function openApp(initialUrl: string) {
  redirectSystemPath({ path: initialUrl, initial: true });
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
  ['/delete-profile', 'Delete profile screen'],
  ['/', 'Start screen'],
])('a later sign-in after a start with %s opens the %s', async (url, text) => {
  const app = await openApp(url);
  await app.restore({ signedIn: false, ready: true });
  await app.restore({ signedIn: true, ready: true });
  expect(await screen.findByText(text)).toBeOnTheScreen();
});

it('leaves a screen that opened together with the session', async () => {
  const app = await openApp('/');
  await app.restoreAndOpenProfile();
  expect(await screen.findByText('Profile screen')).toBeOnTheScreen();
});

async function openUnguardedNote(waitsForSession: boolean) {
  const mounted = jest.fn();
  let restore: () => void = () => undefined;
  function NoteScreen(): ReactElement {
    const { title } = useLocalSearchParams();
    const [text, setText] = useState('');
    useEffect(() => {
      mounted();
    }, []);
    return (
      <>
        <Text>{`Note ${String(title)}`}</Text>
        <TextInput
          accessibilityLabel="Text"
          accessibilityHint="Holds the note"
          value={text}
          onChangeText={setText}
        />
      </>
    );
  }
  function Layout(): ReactElement {
    const [signedIn, setSignedIn] = useState(false);
    useEffect(() => {
      restore = () => {
        setSignedIn(true);
      };
    }, []);
    useSignInReturn(signedIn, signedIn);
    return waitsForSession && !signedIn ? <Text>Loading</Text> : <Stack />;
  }
  await renderRouter(
    { _layout: Layout, index: () => <Text>Start screen</Text>, 'delete-profile': NoteScreen },
    { initialUrl: '/delete-profile?title=one' },
  );
  return {
    mounted,
    restore: () =>
      act(() => {
        restore();
      }),
  };
}

it('keeps typed text and the query when the session comes back on an open screen', async () => {
  const app = await openUnguardedNote(false);
  await fireEvent.changeText(screen.getByLabelText('Text'), 'typed');
  await app.restore();
  expect(screen.getByLabelText('Text')).toHaveDisplayValue('typed');
  expect(screen.getByText('Note one')).toBeOnTheScreen();
  expect(app.mounted).toHaveBeenCalledTimes(1);
});

it('mounts the opened screen once behind a loading screen', async () => {
  const app = await openUnguardedNote(true);
  await app.restore();
  expect(await screen.findByText('Note one')).toBeOnTheScreen();
  expect(app.mounted).toHaveBeenCalledTimes(1);
});
