import { act, render, screen } from '@testing-library/react-native';
import type { ConsentState } from '@baukit/analytics-core';
import { InMemoryRecordStore } from '@baukit/data-contracts';
import {
  type AppearanceValues,
  InMemoryPreferenceStore,
  type LastUsedAppearance,
} from '@baukit/preferences-core';
import { useEffect } from 'react';
import { Text } from 'react-native';

import type { AppPreferenceRecord } from './app-preferences';

let mockConsent: ConsentState;
let mockLanguage: unknown;
let mockColors: AppearanceValues;
let mockRecords: InMemoryRecordStore<AppPreferenceRecord>;

jest.mock('./analytics', () => ({
  loadAnalytics: () =>
    Promise.resolve({
      setConsent: (next: ConsentState) => {
        mockConsent = next;
      },
    }),
}));
jest.mock('./settings/device-appearance', () => ({
  createDeviceAppearance: (): LastUsedAppearance => ({
    read: () => mockColors,
    write: ({ mode, primary, secondary }) => {
      mockColors = { mode, primary, secondary };
    },
  }),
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
  initializeI18n: (language: unknown) => {
    mockLanguage = language;
    return Promise.resolve();
  },
  supportedLocales: ['en', 'de'],
}));
jest.mock('./record-store', () => ({
  openAppPreferenceStore: () =>
    Promise.resolve({ records: mockRecords, close: () => Promise.resolve() }),
}));
jest.mock('./screen-marker', () => ({ ScreenMarker: () => null }));

import { AppShell, type AppPreferencesContextValue, useAppPreferences } from './app-shell';

const plum: AppPreferenceRecord = {
  id: 'plum-person',
  language: 'en',
  mode: 'light',
  primary: 'plum',
  secondary: 'plum',
  analytics_consent: 'denied',
};
const green: AppPreferenceRecord = {
  id: 'green-person',
  language: 'de',
  mode: 'dark',
  primary: 'green',
  secondary: 'green',
  analytics_consent: 'granted',
};
const telemetry = { captureError: jest.fn(() => Promise.resolve()) };

let app: AppPreferencesContextValue;

function Shown() {
  const value = useAppPreferences();
  useEffect(() => {
    app = value;
  }, [value]);
  return <Text>{`${value.preferences.language} ${value.preferences.primary}`}</Text>;
}

function shell(subject: string | null, syncRevision?: number) {
  return (
    <AppShell
      preferenceSubjectId={subject}
      {...(syncRevision === undefined ? {} : { syncRevision })}
      telemetry={telemetry}
    >
      <Shown />
    </AppShell>
  );
}

function createGate() {
  let settle: { resolve: () => void; reject: (error: Error) => void } | undefined;
  const opened = new Promise<void>((resolve, reject) => {
    settle = { resolve, reject };
  });
  return {
    opened,
    finish: () => settle?.resolve(),
    fail: () => settle?.reject(new Error('the database is locked')),
  };
}

function holdRead() {
  const gate = createGate();
  const read = mockRecords.get.bind(mockRecords);
  jest.spyOn(mockRecords, 'get').mockImplementationOnce(async (id) => {
    await gate.opened;
    return read(id);
  });
  return gate;
}

function holdWrite() {
  const gate = createGate();
  const write = mockRecords.put.bind(mockRecords);
  jest.spyOn(mockRecords, 'put').mockImplementationOnce(async (record) => {
    await gate.opened;
    return write(record);
  });
  return gate;
}

function holdSignedOutRead() {
  const gate = createGate();
  jest.spyOn(InMemoryPreferenceStore.prototype, 'read').mockImplementationOnce(async () => {
    await gate.opened;
    return { ...mockColors, language: 'system', analyticsConsent: 'unknown' };
  });
  return gate;
}

async function waitTurns(turns: number): Promise<void> {
  for (let turn = 0; turn < turns; turn += 1) await Promise.resolve();
}

beforeEach(async () => {
  mockConsent = 'unknown';
  mockLanguage = undefined;
  mockColors = { mode: 'system', primary: 'product', secondary: 'product' };
  mockRecords = new InMemoryRecordStore<AppPreferenceRecord>();
  await mockRecords.put(plum);
  await mockRecords.put(green);
});

it('keeps the last used colors when a save ends while a reset is still running', async () => {
  const view = await render(shell(plum.id));
  expect(await screen.findByText('en plum')).toBeTruthy();
  const write = holdWrite();
  const signedOut = holdSignedOutRead();

  await act(async () => {
    const saving = app.updatePreferences({ language: 'de' });
    await waitTurns(20);
    const reset = app.resetPreferenceIdentity();
    write.finish();
    await saving;
    expect(mockColors.primary).toBe('plum');
    signedOut.finish();
    await reset;
  });
  await view.rerender(shell(null));

  expect(await screen.findByText('system plum')).toBeTruthy();
  expect(mockColors.primary).toBe('plum');
  expect(mockConsent).toBe('unknown');
});

it('keeps the last used colors when a save ends while the next account is read', async () => {
  const view = await render(shell(plum.id));
  expect(await screen.findByText('en plum')).toBeTruthy();
  const write = holdWrite();
  let saving: Promise<unknown> = Promise.resolve();
  await act(async () => {
    saving = app.updatePreferences({ language: 'de' });
    await waitTurns(20);
  });
  const read = holdRead();
  await view.rerender(shell(green.id));

  await act(async () => {
    write.finish();
    await saving;
  });
  expect(mockColors.primary).toBe('plum');

  await act(async () => {
    read.finish();
    await waitTurns(20);
  });
  expect(screen.getByText('de green')).toBeTruthy();
  expect(mockColors.primary).toBe('green');
});

it.each(['finish', 'fail'] as const)(
  'keeps the settings of an account when the read of the one before it ends late: %s',
  async (end) => {
    const read = holdRead();
    const view = await render(shell(plum.id));
    await view.rerender(shell(green.id));
    expect(await screen.findByText('de green')).toBeTruthy();

    await act(async () => {
      read[end]();
      await waitTurns(20);
    });

    expect(mockLanguage).toBe('de');
    expect(mockConsent).toBe('granted');
    expect(mockColors.primary).toBe('green');
  },
);

it('applies the defaults when the read of the current account fails', async () => {
  const view = await render(shell(green.id));
  expect(await screen.findByText('de green')).toBeTruthy();
  const read = holdRead();
  await view.rerender(shell(plum.id));

  await act(async () => {
    read.fail();
    await waitTurns(20);
  });

  expect(screen.getByText('system product')).toBeTruthy();
  expect(mockLanguage).toBe('system');
  expect(mockConsent).toBe('unknown');
  expect(mockColors.primary).toBe('green');
});

it('applies the saved grant of an account while a grant of the one before is still saved', async () => {
  const view = await render(shell(plum.id));
  expect(await screen.findByText('en plum')).toBeTruthy();
  const write = holdWrite();
  let saving: Promise<unknown> = Promise.resolve();
  await act(async () => {
    saving = app.setConsent('granted');
    await waitTurns(20);
  });

  await view.rerender(shell(green.id));
  expect(await screen.findByText('de green')).toBeTruthy();
  expect(mockConsent).toBe('granted');

  await act(async () => {
    write.finish();
    await saving;
  });
  expect(mockConsent).toBe('granted');
});

it('keeps a change that was saved while the read of the account failed', async () => {
  const view = await render(shell(green.id));
  expect(await screen.findByText('de green')).toBeTruthy();
  const read = holdRead();
  await view.rerender(shell(plum.id));

  await act(async () => {
    await app.updatePreferences({ language: 'de' });
    read.fail();
    await waitTurns(20);
  });

  expect(screen.getByText(/^de /)).toBeTruthy();
  expect(mockLanguage).toBe('de');
});

it('keeps the saved last used color when a refresh answers during a save that then fails', async () => {
  const view = await render(shell(plum.id, 1));
  expect(await screen.findByText('en plum')).toBeTruthy();
  expect(mockColors.primary).toBe('plum');

  const write = holdWrite();
  let saving: Promise<unknown> = Promise.resolve();
  await act(async () => {
    saving = app.updatePreferences({ primary: 'green' });
    await waitTurns(20);
  });

  await mockRecords.put({ ...plum, language: 'de' });
  await act(async () => {
    await view.rerender(shell(plum.id, 2));
    await waitTurns(20);
  });

  await act(async () => {
    write.fail();
    await expect(saving).rejects.toThrow('the database is locked');
  });

  expect(screen.getByText('de plum')).toBeTruthy();
  expect(mockColors.primary).toBe('plum');
});
