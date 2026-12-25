import { render, screen } from '@testing-library/react-native';
import { Text } from 'react-native';

jest.mock('./analytics', () => ({
  loadAnalytics: () => Promise.resolve({ setConsent: () => undefined }),
}));
jest.mock('./app-status', () => ({
  ApiUnavailableBanner: () => null,
  ThemedErrorBoundary: ({ children }: { readonly children: unknown }) => children,
}));
jest.mock('./purchases', () => ({
  purchaseFlow: () => ({ signOut: () => Promise.resolve() }),
}));
jest.mock('@baukit/purchases-core/react', () => ({
  PurchasesProvider: ({ children }: { readonly children: unknown }) => children,
}));
jest.mock('./localization/i18n', () => ({
  initializeI18n: () => Promise.resolve(),
  supportedLocales: ['en', 'de'],
}));
jest.mock('./settings/device-appearance', () => ({
  createDeviceAppearance: () => ({
    read: () => ({ mode: 'system', primary: 'product', secondary: 'product' }),
    write: () => undefined,
  }),
}));
jest.mock('./record-store', () => ({ openAppPreferenceStore: jest.fn() }));
jest.mock('./screen-marker', () => ({ ScreenMarker: () => null }));

import { AppShell } from './app-shell';
import { openAppPreferenceStore } from './record-store';

it('reports why the preferences did not open, without the message, and starts the app', async () => {
  const cause = Object.assign(new Error('unable to open /data/person-1.db'), {
    code: 'ERR_INTERNAL_SQLITE_ERROR',
  });
  jest
    .mocked(openAppPreferenceStore)
    .mockRejectedValue(new TypeError('person-1 has no database', { cause }));
  const captureError = jest.fn((_error: unknown, _context?: object) => Promise.resolve());
  const telemetry = { captureError };

  await render(
    <AppShell telemetry={telemetry}>
      <Text>the app</Text>
    </AppShell>,
  );

  expect(await screen.findByText('the app')).toBeOnTheScreen();
  expect(captureError).toHaveBeenCalledTimes(1);
  const [report, context] = captureError.mock.calls[0] ?? [];
  expect(report).toMatchObject({ name: 'TypeError, Error ERR_INTERNAL_SQLITE_ERROR' });
  expect(context).toEqual({ componentName: 'preferences' });
  expect(JSON.stringify([String(report), context])).not.toContain('person-1');
});
