import { Text } from 'react-native';
import { Redirect, Slot } from 'expo-router';
import { renderRouter, screen } from 'expo-router/testing-library';
import { TelemetryErrorBoundary } from '@baukit/telemetry-native';

import { ScreenMarker } from './screen-marker';

const telemetry = { captureError: jest.fn() };

function Root() {
  return (
    <TelemetryErrorBoundary client={telemetry} fallback={() => <Text>Crashed</Text>}>
      <Slot />
      <ScreenMarker />
    </TelemetryErrorBoundary>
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
  expect(screen.getByTestId('screen:/workspace/items')).toBeTruthy();
});

it('names the target of a redirect', async () => {
  await renderRouter(routes, { initialUrl: '/moved' });
  expect(await screen.findByTestId('screen:/')).toBeTruthy();
  expect(screen.queryByTestId('screen:/moved')).toBeNull();
});

it('is gone when the screen throws', async () => {
  const consoleError = jest.spyOn(console, 'error').mockImplementation(() => undefined);
  await renderRouter(routes, { initialUrl: '/broken' });
  consoleError.mockRestore();
  expect(await screen.findByText('Crashed')).toBeTruthy();
  expect(screen.queryByTestId('screen:/broken')).toBeNull();
});
