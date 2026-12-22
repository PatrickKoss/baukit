import { act, render, screen } from '@testing-library/react-native';
import { NavigationBar } from 'expo-navigation-bar';
import { Appearance, Platform, Text } from 'react-native';

import type { ThemePreference } from './app-preferences';
import { defaultAppearance } from './settings/appearance';
import { AppThemeProvider, useTheme } from './theme';

jest.unmock('react-native/Libraries/Utilities/useColorScheme');

type Look = 'light' | 'dark';

function nativeLook(device: Look) {
  const listeners = new Set<() => void>();
  const native = { device, forced: undefined as Look | undefined };
  const shown = (): Look => native.forced ?? native.device;
  const changed = (): void => {
    for (const listener of listeners) listener();
  };
  jest.spyOn(Appearance, 'getColorScheme').mockImplementation(shown);
  jest.spyOn(Appearance, 'addChangeListener').mockImplementation((listener) => {
    const notify = (): void => {
      listener({ colorScheme: shown() });
    };
    listeners.add(notify);
    return { remove: () => listeners.delete(notify) };
  });
  const setColorScheme = jest.spyOn(Appearance, 'setColorScheme').mockImplementation((scheme) => {
    native.forced = scheme === 'unspecified' ? undefined : scheme;
    changed();
  });
  return {
    shown,
    setColorScheme,
    changeDevice: (look: Look): void => {
      native.device = look;
      changed();
    },
  };
}

function ShownLook() {
  return <Text testID="app-look">{useTheme().resolvedScheme}</Text>;
}

function app(mode: ThemePreference) {
  const appearance = { ...defaultAppearance, mode };
  return (
    <AppThemeProvider appearance={appearance} persistAppearance={() => Promise.resolve()}>
      <ShownLook />
    </AppThemeProvider>
  );
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe('AppThemeProvider', () => {
  it.each([
    ['light', 'dark'],
    ['dark', 'light'],
    ['dark', 'dark'],
    ['light', 'light'],
  ] as const)('gives native views the look of the app: device %s, app %s', async (device, mode) => {
    const native = nativeLook(device);

    await render(app(mode));

    expect(native.shown()).toBe(mode);
    expect(screen.getByTestId('app-look')).toHaveTextContent(mode);
  });

  it('follows the device again after a look of its own', async () => {
    const native = nativeLook('light');
    const view = await render(app('dark'));

    await view.rerender(app('system'));
    expect(native.shown()).toBe('light');
    expect(screen.getByTestId('app-look')).toHaveTextContent('light');

    await act(() => {
      native.changeDevice('dark');
    });
    expect(native.shown()).toBe('dark');
    expect(screen.getByTestId('app-look')).toHaveTextContent('dark');
  });

  it('keeps its own look when the device changes', async () => {
    const native = nativeLook('light');
    const view = await render(app('light'));

    await act(() => {
      native.changeDevice('dark');
    });
    expect(native.shown()).toBe('light');
    expect(screen.getByTestId('app-look')).toHaveTextContent('light');

    await view.rerender(app('system'));
    expect(native.shown()).toBe('dark');
    expect(screen.getByTestId('app-look')).toHaveTextContent('dark');
  });

  it('keeps the buttons of the Android navigation bar readable', async () => {
    jest.replaceProperty(Platform, 'OS', 'android');
    const buttons = jest.spyOn(NavigationBar, 'setStyle').mockImplementation(() => undefined);
    nativeLook('light');

    const view = await render(app('dark'));
    expect(buttons).toHaveBeenLastCalledWith('light');

    await view.rerender(app('system'));
    expect(buttons).toHaveBeenLastCalledWith('dark');
  });

  it('sets no native look on the web', async () => {
    jest.replaceProperty(Platform, 'OS', 'web');
    const native = nativeLook('dark');
    const buttons = jest.spyOn(NavigationBar, 'setStyle');

    await render(app('light'));

    expect(buttons).not.toHaveBeenCalled();
    expect(native.setColorScheme).not.toHaveBeenCalled();
    expect(screen.getByTestId('app-look')).toHaveTextContent('light');
  });
});
