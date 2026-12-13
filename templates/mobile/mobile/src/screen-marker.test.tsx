import { Text } from 'react-native';
import { Redirect, Slot } from 'expo-router';
import { renderRouter, screen } from 'expo-router/testing-library';

import { ThemedErrorBoundary } from './app-status';
import { initializeI18n } from './localization/i18n';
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
