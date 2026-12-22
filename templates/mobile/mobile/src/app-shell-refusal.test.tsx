import { act, render, screen } from '@testing-library/react-native';
import type { ConsentState } from '@baukit/analytics-core';
import { InMemoryRecordStore } from '@baukit/data-contracts';
import { useEffect } from 'react';
import { Text } from 'react-native';

import type { AppPreferenceRecord } from './app-preferences';

let mockConsent: ConsentState;
const mockSetConsent = jest.fn((next: ConsentState) => {
  mockConsent = next;
});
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
  initializeI18n: () => Promise.resolve(),
  supportedLocales: ['en'],
}));
jest.mock('expo-sqlite', () => ({
  openDatabaseAsync: () => Promise.resolve({ closeAsync: () => Promise.resolve() }),
}));
jest.mock('./record-store', () => ({
  createAppPreferenceRecordStore: () => Promise.resolve(mockRecords),
}));
jest.mock('./screen-marker', () => ({ ScreenMarker: () => null }));

import { AppShell, type AppPreferencesContextValue, useAppPreferences } from './app-shell';

const stored: AppPreferenceRecord = {
  id: 'device',
  language: 'en',
  mode: 'light',
  primary: 'plum',
  secondary: 'green',
  analytics_consent: 'granted',
};
const telemetry = { captureError: jest.fn(() => Promise.resolve()) };
const saveFailure = new Error('the database is full');

let app: AppPreferencesContextValue;

function Shown() {
  const value = useAppPreferences();
  useEffect(() => {
    app = value;
  }, [value]);
  return <Text>{`${value.consent} ${value.preferences.mode}`}</Text>;
}

function shell(syncRevision: number) {
  return (
    <AppShell syncRevision={syncRevision} telemetry={telemetry}>
      <Shown />
    </AppShell>
  );
}

async function startWith(consent: ConsentState) {
  await mockRecords.put({ ...stored, analytics_consent: consent });
  const view = await render(shell(1));
  expect(await screen.findByText(`${consent} light`)).toBeTruthy();
  expect(mockConsent).toBe(consent);
  return view;
}

function failNextSave(): void {
  jest.spyOn(mockRecords, 'put').mockRejectedValueOnce(saveFailure);
}

async function refuseWithFailedSave(): Promise<void> {
  failNextSave();
  await act(async () => {
    await expect(app.setConsent('denied')).rejects.toBe(saveFailure);
  });
}

async function holdGrant(): Promise<() => Promise<void>> {
  let failSave: (error: Error) => void = () => undefined;
  jest.spyOn(mockRecords, 'put').mockReturnValueOnce(
    new Promise((_, reject) => {
      failSave = reject;
    }),
  );
  let saving: Promise<void> = Promise.resolve();
  await act(async () => {
    saving = app.setConsent('granted');
    await Promise.resolve();
  });
  return async () => {
    await act(async () => {
      failSave(saveFailure);
      await expect(saving).rejects.toBe(saveFailure);
    });
  };
}

beforeEach(() => {
  jest.clearAllMocks();
  mockConsent = 'unknown';
  mockRecords = new InMemoryRecordStore<AppPreferenceRecord>();
});

it.each(['denied', 'unknown'] as const)(
  'stops analytics for the choice %s while its save is still running',
  async (choice) => {
    await startWith('granted');
    let finishSave: () => void = () => undefined;
    jest.spyOn(mockRecords, 'put').mockReturnValueOnce(
      new Promise((resolve) => {
        finishSave = resolve;
      }),
    );

    let saving: Promise<void> = Promise.resolve();
    await act(async () => {
      saving = app.setConsent(choice);
      await Promise.resolve();
    });
    expect(mockConsent).toBe(choice);

    await act(async () => {
      finishSave();
      await saving;
    });
    expect(mockConsent).toBe(choice);
  },
);

it('keeps analytics stopped after the save of a refusal failed', async () => {
  const view = await startWith('granted');
  await refuseWithFailedSave();
  expect(mockConsent).toBe('denied');

  await act(async () => {
    await app.updatePreferences({ mode: 'dark' });
  });
  expect(mockConsent).toBe('denied');

  await mockRecords.put({ ...stored, mode: 'system' });
  await view.rerender(shell(2));
  expect(await screen.findByText('denied system')).toBeTruthy();
  expect(mockConsent).toBe('denied');
});

it('starts analytics again with a saved grant after a refusal that was not saved', async () => {
  await startWith('granted');
  await refuseWithFailedSave();

  await act(() => app.setConsent('granted'));

  expect(mockConsent).toBe('granted');
});

it('keeps a refusal when an earlier grant is saved after it', async () => {
  await startWith('unknown');
  await act(async () => {
    const grant = app.setConsent('granted');
    const refusal = app.setConsent('denied');
    await Promise.all([grant, refusal]);
  });

  expect(mockSetConsent).not.toHaveBeenCalledWith('granted');
  expect(mockConsent).toBe('denied');
});

it('does not start analytics when the save of a grant fails', async () => {
  await startWith('denied');
  failNextSave();

  await act(async () => {
    await expect(app.setConsent('granted')).rejects.toBe(saveFailure);
  });

  expect(mockSetConsent).not.toHaveBeenCalledWith('granted');
  expect(mockConsent).toBe('denied');
});

it('does not start analytics for an unsaved grant when a sync changes another setting', async () => {
  const view = await startWith('denied');
  const failSave = await holdGrant();

  await mockRecords.put({ ...stored, mode: 'dark', analytics_consent: 'denied' });
  await view.rerender(shell(2));
  expect(await screen.findByText('granted dark')).toBeTruthy();
  expect(mockConsent).toBe('denied');

  await failSave();
  expect(mockSetConsent).not.toHaveBeenCalledWith('granted');
  expect(mockConsent).toBe('denied');
});

it.each([
  { before: 'granted', synced: 'denied' },
  { before: 'denied', synced: 'granted' },
] as const)(
  'follows the synced choice $synced when the save of a grant fails',
  async ({ before, synced }) => {
    const view = await startWith(before);
    const failSave = await holdGrant();
    await mockRecords.put({ ...stored, mode: 'dark', analytics_consent: synced });
    await view.rerender(shell(2));
    expect(await screen.findByText('granted dark')).toBeTruthy();
    expect(mockConsent).toBe(before);

    await failSave();

    expect(screen.getByText(`${synced} dark`)).toBeTruthy();
    expect(mockConsent).toBe(synced);
  },
);
