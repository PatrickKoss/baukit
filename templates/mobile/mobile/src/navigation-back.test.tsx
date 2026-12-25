import { act, fireEvent, render, screen, waitFor } from '@testing-library/react-native';
import { BackHandler, Platform, Text } from 'react-native';
import { ExpoRoot, Stack, router, usePathname, type Href } from 'expo-router';
import type { ComponentType } from 'react';

import rows from '../.maestro/navigation-back.json';
import TabLayout from '../app/(tabs)/_layout';
import * as workspace from '../app/(tabs)/workspace/_layout';
import { initializeI18n } from './localization/i18n';
import { WorkspacePicker } from './navigation-shell';

jest.mock('./theme', () => {
  const theme = jest.requireActual<typeof import('./theme')>('./theme');
  return { ...theme, useTheme: () => ({ theme: theme.createTheme('light') }) };
});
{% if context.auth_enabled %}jest.mock('./auth', () => ({ useAuth: () => ({ signOut: jest.fn() }) }));
jest.mock('./app-shell', () => ({
  useAppPreferences: () => ({ resetPreferenceIdentity: jest.fn() }),
}));
{% endif %}
interface Step {
  /**
   * The control to press, or each one in order when the first opens a menu. A list in the list
   * holds the labels of one control in every language.
   */
  readonly press?: string | readonly (string | readonly string[])[];
  readonly open?: string;
  readonly screen: string;
}

const isOneOf = (names: string | readonly string[]) => {
  const labels = [names].flat().map((label) => label.replace(/[\\^$.*+?()[\]{}|]/g, '\\$&'));
  return new RegExp(`^(?:${labels.join('|')})$`);
};

type BackListener = Parameters<typeof BackHandler.addEventListener>[1];

const Path = () => <Text testID="path">{usePathname()}</Text>;
const WorkspaceScreen = () => (
  <>
    <WorkspacePicker />
    <Path />
  </>
);
{% if context.auth_enabled %}const Profile = () => (
  <>
    <Path />
    <Text
      accessibilityRole="link"
      onPress={() => {
        router.navigate('/delete-profile');
      }}
    >
      Delete profile
    </Text>
  </>
);
{% endif %}
const modules: Record<string, object & { readonly default: ComponentType }> = {
  './_layout.tsx': { default: () => <Stack /> },
  './(tabs)/_layout.tsx': { default: TabLayout },
  './(tabs)/index.tsx': { default: Path },
  './(tabs)/workspace/_layout.tsx': workspace,
  './(tabs)/workspace/items.tsx': { default: WorkspaceScreen },
  './(tabs)/workspace/privacy.tsx': { default: WorkspaceScreen },
  './(tabs)/settings.tsx': { default: Path },
{% if context.auth_enabled %}  './(tabs)/profile.tsx': { default: Profile },
  './delete-profile.tsx': { default: Path },
{% if context.backend %}  './settings/activity.tsx': { default: Path },
  './settings/permissions.tsx': { default: Path },
{% endif %}{% endif %}};
const context = Object.assign((id: string) => modules[id], {
  keys: () => Object.keys(modules),
  resolve: (id: string) => id,
  id: 'app',
});

async function expectScreen(path: string): Promise<void> {
  await waitFor(() => {
    expect(screen.getByTestId('path')).toHaveTextContent(path);
  });
}

async function take({ press, open, screen: path }: Step): Promise<void> {
  if (press === undefined) {
    await act(() => {
      router.navigate((open ?? path) as Href);
    });
  } else {
    for (const name of [press].flat()) {
      await fireEvent.press(
        screen.getByRole(/^(?:link|button|menuitem)$/, { name: isOneOf(name) }),
      );
    }
  }
  await expectScreen(path);
}

/** Stands in for the Back button of Android. The newest listener decides first. */
function installBackButton(): () => Promise<boolean> {
  const event = { type: 'hardwareBackPress', timeStamp: 0 };
  const listeners = new Set<BackListener>();
  jest.spyOn(BackHandler, 'addEventListener').mockImplementation((_event, listener) => {
    listeners.add(listener);
    return { remove: () => listeners.delete(listener) };
  });
  return async () => {
    let handled = false;
    await act(() => {
      handled = [...listeners].reverse().some((listener) => listener(event) === true);
    });
    return handled;
  };
}

beforeEach(async () => {
  jest.useFakeTimers();
  jest.replaceProperty(Platform, 'OS', 'android');
  await initializeI18n('en');
});

afterEach(() => {
  jest.useRealTimers();
});

it.each(rows)('goes back $name', async ({ start, steps, back }) => {
  const pressBack = installBackButton();
  await render(<ExpoRoot context={context} location={start} />);
  await expectScreen(start);
  for (const step of steps) await take(step);
  for (const path of back) {
    expect(await pressBack()).toBe(true);
    await expectScreen(path);
  }
  expect(await pressBack()).toBe(false);
});
