{% if not context.auth_enabled %}import type { ReactElement } from 'react';
import { fireEvent, render, screen } from '@testing-library/react-native';
import type { ConsentState } from '@baukit/analytics-core';
import { InMemoryRecordStore } from '@baukit/data-contracts';

import type { AppPreferenceRecord } from './app-preferences';

let mockRecords: InMemoryRecordStore<AppPreferenceRecord>;

jest.mock('./analytics', () => ({
  loadAnalytics: () => Promise.resolve({ setConsent: jest.fn(), capture: jest.fn() }),
}));
jest.mock('./api', () => ({ listItems: () => Promise.resolve([]) }));
jest.mock('./app-status', () => ({
  ApiUnavailableBanner: () => null,
  ThemedErrorBoundary: ({ children }: { readonly children: unknown }) => children,
}));
jest.mock('./purchases', () => ({ purchaseFlow: () => ({ signOut: () => Promise.resolve() }) }));
jest.mock('@baukit/purchases-core/react', () => ({
  PurchasesProvider: ({ children }: { readonly children: unknown }) => children,
}));
jest.mock('expo-router', () => ({
  ...jest.requireActual<typeof import('expo-router')>('expo-router'),
  useFocusEffect: () => undefined,
}));
jest.mock('expo-sqlite', () => ({
  openDatabaseAsync: () => Promise.resolve({ closeAsync: () => Promise.resolve() }),
}));
jest.mock('./record-store', () => ({
  createAppPreferenceRecordStore: () => Promise.resolve(mockRecords),
}));
jest.mock('./screen-marker', () => ({ ScreenMarker: () => null }));

import TodayScreen from '../app/(tabs)/index';
import { AppShell } from './app-shell';
import { defaultAppearance } from './settings/appearance';
import { SettingsScreen } from './settings/settings-screen';

const telemetry = { captureError: jest.fn(() => Promise.resolve()) };
const ON = 'Usage analytics is on.';
const OFF = 'Usage analytics is off.';
const NOT_SAVED = 'Could not save your choice. Try again.';

async function open(page: ReactElement, saved: ConsentState): Promise<void> {
  mockRecords = new InMemoryRecordStore<AppPreferenceRecord>();
  await mockRecords.put({
    ...defaultAppearance,
    id: 'device',
    language: 'en',
    analytics_consent: saved,
  });
  await render(<AppShell telemetry={telemetry}>{page}</AppShell>);
  await screen.findByText('Usage analytics');
}

async function press(name: 'Allow' | 'Deny'): Promise<void> {
  await fireEvent.press(screen.getByRole('button', { name }));
}

function failNextSave(): void {
  jest.spyOn(mockRecords, 'put').mockRejectedValueOnce(new Error('the database is full'));
}

it('says in the settings that analytics is off while a refusal is not saved', async () => {
  await open(<SettingsScreen />, 'granted');
  failNextSave();

  await press('Deny');
  expect(await screen.findAllByText(NOT_SAVED)).toHaveLength(1);
  expect(screen.getByText(OFF)).toBeOnTheScreen();
  expect(screen.queryByText(ON)).toBeNull();
  expect(screen.queryByText(/server/u)).toBeNull();

  await press('Deny');
  expect(screen.queryByText(NOT_SAVED)).toBeNull();
  expect(screen.getByText(OFF)).toBeOnTheScreen();
});

it.each(['Allow', 'Deny'] as const)(
  'keeps the first choice on the start screen when saving %s fails',
  async (choice) => {
    await open(<TodayScreen />, 'unknown');
    failNextSave();

    await press(choice);
    expect(await screen.findAllByText(NOT_SAVED)).toHaveLength(1);
    expect(screen.queryByText(ON)).toBeNull();

    await press(choice);
    expect(screen.queryByText(NOT_SAVED)).toBeNull();
    expect(screen.queryByText('Usage analytics')).toBeNull();
  },
);
{% endif %}