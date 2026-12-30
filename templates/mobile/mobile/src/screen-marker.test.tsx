import { act, render } from '@testing-library/react-native';
import { type ReactNode, useEffect, useState } from 'react';
import { Linking, Platform, Text } from 'react-native';
import { ExpoRoot, Redirect, Slot, Stack } from 'expo-router';
import { renderRouter, screen } from 'expo-router/testing-library';

import { ThemedErrorBoundary } from './app-status';
import { initializeI18n } from './localization/i18n';
import { PRODUCT_NAME } from './product';
import { ScreenMarker } from './screen-marker';

jest.mock('./theme', () => {
  const theme = jest.requireActual<typeof import('./theme')>('./theme');
  return { ...theme, useTheme: () => ({ theme: theme.createTheme('light') }) };
});

const telemetry = { captureError: jest.fn(() => Promise.resolve()) };

beforeEach(async () => {
  await initializeI18n('en');
});

function Root() {
  return (
    <ThemedErrorBoundary telemetry={telemetry}>
      <Slot />
      <ScreenMarker />
    </ThemedErrorBoundary>
  );
}

function Broken(): never {
  throw new Error('broken screen');
}

const routes = {
  _layout: Root,
  index: () => <Text>Home</Text>,
  'workspace/items': () => <Text>Items</Text>,
  moved: () => <Redirect href="/" />,
  broken: Broken,
};

it('names the open route', async () => {
  await renderRouter(routes, { initialUrl: '/workspace/items' });
  expect(screen.getByTestId('screen</workspace/items>')).toBeTruthy();
});

it('cannot be selected by an id equal to the last route segment', async () => {
  await renderRouter(routes, { initialUrl: '/workspace/items' });
  expect(screen.getByTestId(/^screen/)).toBeTruthy();
  // Maestro's id filter: regex.matches(id) || regex.matches(id.substringAfterLast('/'))
  expect(screen.queryByTestId(/(^|\/)items$/)).toBeNull();
});

it('covers the screen, where Maestro on Android finds it', async () => {
  await renderRouter(routes, { initialUrl: '/' });
  expect(screen.getByTestId('screen</>')).toHaveStyle({
    position: 'absolute',
    top: 0,
    right: 0,
    bottom: 0,
    left: 0,
    pointerEvents: 'none',
  });
});

it('covers no text in a browser, where axe could not measure its contrast', async () => {
  jest.replaceProperty(Platform, 'OS', 'web');
  await renderRouter(routes, { initialUrl: '/' });
  expect(screen.getByTestId('screen</>')).not.toHaveStyle({ right: 0 });
  expect(screen.getByTestId('screen</>')).not.toHaveStyle({ bottom: 0 });
});

it('names the target of a redirect', async () => {
  await renderRouter(routes, { initialUrl: '/moved' });
  expect(await screen.findByTestId('screen</>')).toBeTruthy();
  expect(screen.queryByTestId('screen</moved>')).toBeNull();
});

it('is gone when the screen throws', async () => {
  const consoleError = jest.spyOn(console, 'error').mockImplementation(() => undefined);
  await renderRouter(routes, { initialUrl: '/broken' });
  consoleError.mockRestore();
  expect(await screen.findByText('Something went wrong')).toBeTruthy();
  expect(screen.queryByTestId('screen</broken>')).toBeNull();
});

afterEach(() => {
  jest.restoreAllMocks();
});

let openGate = (): void => undefined;

function Gate({ children }: { readonly children: ReactNode }) {
  const [open, setOpen] = useState(false);
  useEffect(() => {
    openGate = () => {
      setOpen(true);
    };
  }, []);
  return open ? children : null;
}

const gatedRoutes: Record<string, { readonly default: () => ReactNode }> = {
  './_layout.tsx': {
    default: () => (
      <>
        <Stack layout={({ children }) => <Gate>{children}</Gate>} />
        <ScreenMarker />
      </>
    ),
  },
  './index.tsx': { default: () => <Text>Home</Text> },
  './workspace/items.tsx': { default: () => <Text>Items</Text> },
};

it('names the route of an Android link that started the app once its screen shows', async () => {
  jest.replaceProperty(Platform, 'OS', 'android');
  jest.spyOn(Linking, 'getInitialURL').mockResolvedValue(`${PRODUCT_NAME}:///workspace/items`);
  const context = Object.assign((id: string) => gatedRoutes[id], {
    keys: () => Object.keys(gatedRoutes),
    resolve: (id: string) => id,
    id: 'app',
  });
  await render(<ExpoRoot context={context} />);
  await screen.findByTestId(/^screen</);

  await act(() => {
    openGate();
  });

  expect(await screen.findByText('Items')).toBeTruthy();
  expect(await screen.findByTestId('screen</workspace/items>')).toBeTruthy();
});
