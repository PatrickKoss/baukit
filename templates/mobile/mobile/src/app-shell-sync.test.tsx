import { act, render, screen } from '@testing-library/react-native';
import { InMemoryRecordStore } from '@baukit/data-contracts';
import { Text } from 'react-native';

import type { AppPreferenceRecord } from './app-preferences';

const mockSetConsent = jest.fn();
const mockInitializeI18n = jest.fn(() => Promise.resolve());
let mockRecords: InMemoryRecordStore<AppPreferenceRecord>;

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
  initializeI18n: mockInitializeI18n,
  supportedLocales: ['en', 'de'],
}));
jest.mock('expo-sqlite', () => ({
  openDatabaseAsync: () => Promise.resolve({ closeAsync: () => Promise.resolve() }),
}));
jest.mock('./record-store', () => ({
  createAppPreferenceRecordStore: () => Promise.resolve(mockRecords),
}));
jest.mock('./screen-marker', () => ({ ScreenMarker: () => null }));

import { AppShell, useAppPreferences } from './app-shell';

const stored: AppPreferenceRecord = {
  id: 'device',
  language: 'en',
  mode: 'light',
  primary: 'plum',
  secondary: 'green',
  analytics_consent: 'granted',
};
const synced: AppPreferenceRecord = {
  ...stored,
  language: 'de',
  mode: 'dark',
  analytics_consent: 'denied',
};
const telemetry = { captureError: jest.fn(() => Promise.resolve()) };

function Shown() {
  const { language, mode, analyticsConsent } = useAppPreferences().preferences;
  return <Text>{[language, mode, analyticsConsent].join(' ')}</Text>;
}

function shell(syncRevision: number) {
  return (
    <AppShell syncRevision={syncRevision} telemetry={telemetry}>
      <Shown />
    </AppShell>
  );
}

beforeEach(async () => {
  jest.clearAllMocks();
  mockRecords = new InMemoryRecordStore<AppPreferenceRecord>();
  await mockRecords.put(stored);
});

it.each([
  { change: 'rises', before: 1, after: 2 },
  { change: 'starts again at 0', before: 5, after: 0 },
])(
  'shows and applies synced preferences when the revision $change',
  async ({ before, after }) => {
    const view = await render(shell(before));
    expect(await screen.findByText('en light granted')).toBeTruthy();

    await mockRecords.put(synced);
    await view.rerender(shell(after));

    expect(await screen.findByText('de dark denied')).toBeTruthy();
    expect(mockInitializeI18n).toHaveBeenLastCalledWith('de');
    expect(mockSetConsent).toHaveBeenLastCalledWith('denied');
  },
);

it('keeps the shown preferences and reports the error when the read fails', async () => {
  const view = await render(shell(1));
  expect(await screen.findByText('en light granted')).toBeTruthy();
  const failure = new Error('the database is locked');
  jest.spyOn(mockRecords, 'get').mockRejectedValueOnce(failure);

  await act(async () => {
    await view.rerender(shell(2));
  });

  expect(screen.getByText('en light granted')).toBeTruthy();
  expect(telemetry.captureError).toHaveBeenCalledWith(failure);
});
