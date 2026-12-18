import { render, screen } from '@testing-library/react-native';
import { Text } from 'react-native';

const mockSetConsent = jest.fn();
jest.mock('./analytics', () => ({
  loadAnalytics: () => Promise.resolve({ setConsent: mockSetConsent }),
}));
jest.mock('./app-status', () => ({
  ApiUnavailableBanner: () => null,
  ThemedErrorBoundary: ({ children }: { readonly children: unknown }) => children,
}));
jest.mock('./purchases', () => ({ purchaseFlow: () => ({ signOut: () => Promise.resolve() }) }));
jest.mock('@baukit/purchases-core/react', () => ({
  PurchasesProvider: ({ children }: { readonly children: unknown }) => children,
}));
jest.mock('./localization/i18n', () => ({
  initializeI18n: () => Promise.resolve(),
  supportedLocales: ['en'],
}));
jest.mock('expo-sqlite', () => ({
  openDatabaseAsync: () => Promise.reject(new Error('no database')),
}));
jest.mock('./screen-marker', () => ({ ScreenMarker: () => null }));

import { AppShell, useAnalyticsConsent } from './app-shell';

function Consent() {
  return <Text>{useAnalyticsConsent().consent}</Text>;
}

it('does not replace the consent of the account with the device preference', async () => {
  const accountConsent = { consent: 'granted' as const, setConsent: () => Promise.resolve() };
  const telemetry = { captureError: jest.fn() };
  await render(
    <AppShell accountConsent={accountConsent} preferenceSubjectId="profile" telemetry={telemetry}>
      <Consent />
    </AppShell>,
  );

  expect(await screen.findByText('granted')).toBeTruthy();
  expect(mockSetConsent).not.toHaveBeenCalled();
});
