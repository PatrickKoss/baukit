import { act, render, renderHook, waitFor } from '@testing-library/react-native';
import { PersistenceIdentityMismatchError } from '@baukit/data-contracts';
import type { PersistenceSession } from '@baukit/data-contracts/react';

const mockSecureStore = new Map<string, string>();
function mockValidateSecureStoreKey(key: string): void {
  if (!/^[\w.-]+$/.test(key)) throw new Error('Invalid SecureStore key');
}
const REGISTRY_CHUNK = /\.local-data-registry\.v1\.[ab]\.(\d+)$/u;
function storedRegistry(): string {
  return [...mockSecureStore.entries()]
    .flatMap(([key, value]) => {
      const index = REGISTRY_CHUNK.exec(key)?.[1];
      return index === undefined ? [] : [{ index: Number(index), value }];
    })
    .sort((left, right) => left.index - right.index)
    .map(({ value }) => value)
    .join('');
}
const mockAnalyticsReset = jest.fn();
const mockDatabaseFiles = new Set<string>();
const mockOpenDatabase = jest.fn((name: string) => {
  mockDatabaseFiles.add(name);
  return Promise.resolve({
    name,
    execAsync: () => Promise.resolve(),
    closeAsync: () => Promise.resolve(),
  });
});
const mockStoreInitialize = jest.fn(() => Promise.resolve());
const mockStoreClose = jest.fn(() => Promise.resolve());
const mockStoreConstructed = jest.fn();
const mockDeleteDatabase = jest.fn<Promise<void>, [string]>((name) =>
  mockDatabaseFiles.delete(name)
    ? Promise.resolve()
    : Promise.reject(new Error(`Database ${name} not found`)),
);

jest.mock('expo-secure-store', () => ({
  WHEN_UNLOCKED_THIS_DEVICE_ONLY: 'device-only',
  getItemAsync: (key: string) => {
    mockValidateSecureStoreKey(key);
    return Promise.resolve(mockSecureStore.get(key) ?? null);
  },
  setItemAsync: (key: string, value: string, options?: { keychainAccessible?: string }) => {
    if (options?.keychainAccessible !== 'device-only') throw new Error('Item leaves the device');
    mockValidateSecureStoreKey(key);
    if (value.length > 2048) throw new Error('SecureStore item too large');
    mockSecureStore.set(key, value);
    return Promise.resolve();
  },
  deleteItemAsync: (key: string) => {
    mockValidateSecureStoreKey(key);
    mockSecureStore.delete(key);
    return Promise.resolve();
  },
}));
jest.mock('expo-crypto', () => {
  const { createHash } = jest.requireActual<typeof import('node:crypto')>('node:crypto');
  return {
    CryptoDigestAlgorithm: { SHA256: 'SHA-256' },
    digestStringAsync: (_algorithm: string, value: string) =>
      Promise.resolve(createHash('sha256').update(value).digest('hex')),
  };
});
jest.mock('expo-sqlite', () => ({
  openDatabaseAsync: (name: string) => mockOpenDatabase(name),
  deleteDatabaseAsync: (name: string) => mockDeleteDatabase(name),
}));
jest.mock('@baukit/data-contracts-expo-sqlite', () => ({
  ...jest.requireActual<typeof import('@baukit/data-contracts-expo-sqlite')>(
    '@baukit/data-contracts-expo-sqlite',
  ),
  ExpoSqliteStore: class {
    public constructor(...parameters: unknown[]) {
      mockStoreConstructed(...parameters);
    }

    public initialize() {
      return mockStoreInitialize();
    }

    public close() {
      return mockStoreClose();
    }
  },
}));
const mockCaptureError = jest.fn<Promise<void>, [Error, object?]>(() => Promise.resolve());
jest.mock('./api', () => ({
  telemetry: {
    captureError: (error: Error, context?: object) => mockCaptureError(error, context),
  },
}));
jest.mock('./analytics', () => ({
  loadAnalytics: () => Promise.resolve({ reset: mockAnalyticsReset }),
}));

const mockForgetConsent = jest.fn<unknown, [string]>();
jest.mock('./consent', () => ({
  loadAccountConsent: () =>
    Promise.resolve({
      forget: (subject: string) => {
        mockForgetConsent(subject);
      },
    }),
}));

const mockDeletePreferences = jest.fn(() => Promise.resolve());
const mockClosePreferences = jest.fn(() => Promise.resolve());
jest.mock('./record-store', () => ({
  openAppPreferenceStore: () =>
    Promise.resolve({ records: { delete: mockDeletePreferences }, close: mockClosePreferences }),
}));

import { profileErasureMarker } from './erasure-marker';
import {
  type AuthenticatedLocalData,
  AuthenticatedLocalDataProvider,
  useAuthenticatedLocalData,
} from './local-data';

interface LocalDataProbeProps {
  readonly onRender: (localData: AuthenticatedLocalData) => void;
}

function LocalDataProbe({ onRender }: LocalDataProbeProps) {
  onRender(useAuthenticatedLocalData());
  return null;
}

async function renderLocalData(initial: PersistenceSession) {
  let latest: AuthenticatedLocalData | undefined;
  const record = (localData: AuthenticatedLocalData) => {
    latest = localData;
  };
  const tree = (session: PersistenceSession) => (
    <AuthenticatedLocalDataProvider {...session}>
      <LocalDataProbe onRender={record} />
    </AuthenticatedLocalDataProvider>
  );
  const rendered = await render(tree(initial));
  return {
    result: {
      get current(): AuthenticatedLocalData {
        if (latest === undefined) throw new Error('The probe has not rendered.');
        return latest;
      },
    },
    rerender: (session: PersistenceSession) => rendered.rerender(tree(session)),
    unmount: rendered.unmount,
  };
}

async function renderReady(subject: string) {
  const rendered = await renderLocalData({
    profileId: subject,
    sessionExpiredReason: undefined,
  });
  await waitFor(() => {
    expect(rendered.result.current.state.status).toBe('ready');
  });
  mockStoreClose.mockClear();
  mockCaptureError.mockClear();
  return rendered;
}

describe('authenticated local data', () => {
  it('keeps the registry readable past one SecureStore item', async () => {
    const subjects = Array.from({ length: 30 }, (_, index) => `profile-${String(index)}`);
    const rendered = await renderReady('profile-start');
    for (const subject of subjects) {
      await rendered.rerender({ profileId: subject, sessionExpiredReason: undefined });
      await waitFor(() => {
        expect(rendered.result.current.state).toMatchObject({ partition: { subject } });
      });
    }
    const stored = storedRegistry();
    const count = [...mockSecureStore.entries()].find(([key]) => key.endsWith('.chunks'))?.[1];
    expect(Number(count?.slice(2))).toBeGreaterThan(1);
    for (const subject of subjects) expect(stored).toContain(subject);
  });

  it('requires the provider', async () => {
    jest.spyOn(console, 'error').mockImplementation(() => undefined);

    await expect(renderHook(() => useAuthenticatedLocalData())).rejects.toThrow(
      'useAuthenticatedLocalData must be used within AuthenticatedLocalDataProvider.',
    );
  });

  it('opens the server profile partition in its own database', async () => {
    const { result } = await renderReady('subject-open');

    const state = result.current.state;
    if (state.status !== 'ready') throw new Error('Expected a ready partition.');
    expect(state.partition.subject).toBe('subject-open');
    expect(mockOpenDatabase).toHaveBeenCalledWith(`${state.partition.storeName}.db`);
    expect(mockStoreConstructed).toHaveBeenCalledWith(
      expect.objectContaining({ name: `${state.partition.storeName}.db` }),
      'product',
      { closeDatabase: true },
    );
    expect(mockAnalyticsReset).toHaveBeenCalled();
    const registry = storedRegistry();
    expect(registry).toContain('subject-open');
  });

  it('closes the partition on sign-out', async () => {
    const { result, rerender } = await renderReady('subject-sign-out');

    await rerender({ profileId: undefined, sessionExpiredReason: undefined });

    await waitFor(() => {
      expect(result.current.state.status).toBe('signed-out');
    });
    expect(mockStoreClose).toHaveBeenCalledTimes(1);
  });

  it('deletes the closed partition database and removes its registry entry', async () => {
    const { result } = await renderReady('subject-erase');
    const state = result.current.state;
    if (state.status !== 'ready') throw new Error('Expected a ready partition.');
    await act(() => result.current.erase('subject-erase'));
    expect(mockStoreClose).toHaveBeenCalledTimes(1);
    expect(mockDeleteDatabase).toHaveBeenCalledWith(`${state.partition.storeName}.db`);
    expect(result.current.state.status).toBe('signed-out');
    const registry = storedRegistry();
    expect(registry).not.toContain('subject-erase');
    expect(mockForgetConsent).toHaveBeenCalledWith('subject-erase');
    expect(mockDeletePreferences).toHaveBeenCalledWith('subject-erase');
    expect(mockClosePreferences).toHaveBeenCalledTimes(1);
  });

  it('blocks local data when the session expires', async () => {
    const { result, rerender } = await renderReady('subject-expired');

    await rerender({ profileId: 'subject-expired', sessionExpiredReason: 'refresh_rejected' });

    await waitFor(() => {
      expect(result.current.state).toMatchObject({ status: 'blocked', reason: 'session-expired' });
    });
    expect(mockStoreClose).toHaveBeenCalledTimes(1);
    expect(mockDeleteDatabase).not.toHaveBeenCalled();
  });

  it.each([false, true, 'refresh_rejected'] as const)(
    'deletes an erased profile after token clearing: %s',
    async (closed) => {
      const { result, rerender } = await renderReady(`erased-profile-${String(closed)}`);
      const state = result.current.state;
      if (state.status !== 'ready') throw new Error('Expected a ready partition.');
      if (closed !== false) {
        await rerender({
          profileId: undefined,
          sessionExpiredReason: closed === 'refresh_rejected' ? closed : undefined,
        });
        await waitFor(() => {
          expect(result.current.state.status).toBe(
            closed === 'refresh_rejected' ? 'blocked' : 'signed-out',
          );
        });
      }

      await rerender({ profileId: undefined, sessionExpiredReason: 'profile_erased' });

      await waitFor(() => {
        expect(result.current.state).toMatchObject({
          status: 'blocked',
          reason: 'profile-erased',
          cleanup: 'complete',
        });
      });
      expect(mockStoreClose).toHaveBeenCalledTimes(1);
      expect(mockDeleteDatabase).toHaveBeenCalledTimes(1);
      expect(mockDeleteDatabase).toHaveBeenCalledWith(`${state.partition.storeName}.db`);
      const registry = storedRegistry();
      expect(registry).not.toContain(state.partition.subject);
      expect(mockDeletePreferences).toHaveBeenCalledWith(state.partition.subject);
    },
  );

  it('keeps the database of the account before when the next one is erased', async () => {
    const { result, rerender } = await renderReady('profile-before');
    await rerender({ profileId: undefined, sessionExpiredReason: undefined });

    await rerender({
      profileId: undefined,
      sessionExpiredReason: 'profile_erased',
      erased: { profileId: 'profile-erased' },
    });

    await waitFor(() => {
      expect(result.current.state.status).toBe('signed-out');
    });
    expect(mockDeleteDatabase).not.toHaveBeenCalled();
    expect(storedRegistry()).toContain('profile-before');
  });

  it('preserves ownership and reports a failed expiry deletion', async () => {
    const { result, rerender } = await renderReady('profile-delete-failed');
    const failure = new Error('disk unavailable');
    mockDeleteDatabase.mockRejectedValueOnce(failure);

    await rerender({ profileId: undefined, sessionExpiredReason: 'profile_erased' });

    await waitFor(() => {
      expect(result.current.state).toEqual({
        status: 'blocked',
        reason: 'profile-erased',
        cleanup: 'failed',
        error: failure,
      });
    });
    const registry = storedRegistry();
    expect(registry).toContain('profile-delete-failed');
  });

  it('finishes an erasure that stopped after the database file was deleted', async () => {
    const { result, rerender } = await renderReady('profile-repeated-delete');
    const file = mockOpenDatabase.mock.lastCall?.[0] ?? '';
    await rerender({ profileId: undefined, sessionExpiredReason: undefined });
    await profileErasureMarker.mark('profile-repeated-delete', 'confirmed');
    mockForgetConsent.mockImplementationOnce(() => {
      throw new Error('stopped');
    });
    await rerender({ profileId: 'profile-repeated-delete', sessionExpiredReason: undefined });
    await waitFor(() => {
      expect(result.current.state).toMatchObject({ reason: 'unfinished-erasure-failed' });
    });
    expect(mockDatabaseFiles).not.toContain(file);

    await rerender({ profileId: undefined, sessionExpiredReason: undefined });
    await rerender({ profileId: 'profile-repeated-delete', sessionExpiredReason: undefined });

    await waitFor(() => {
      expect(result.current.state).toMatchObject({ reason: 'profile-erased', cleanup: 'complete' });
    });
    expect(mockDatabaseFiles).not.toContain(file);
    expect(storedRegistry()).not.toContain('profile-repeated-delete');
    await expect(profileErasureMarker.stageOf('profile-repeated-delete')).resolves.toBeUndefined();
  });

  it('keeps the data of a deletion without an answer until the person deletes it', async () => {
    const { result, rerender } = await renderReady('profile-unanswered');
    const file = mockOpenDatabase.mock.lastCall?.[0] ?? '';
    await profileErasureMarker.mark('profile-unanswered', 'asked');

    await rerender({ profileId: undefined, sessionExpiredReason: 'refresh_rejected' });
    await waitFor(() => {
      expect(result.current.hasUnansweredErasure).toBe(true);
    });
    expect(mockDatabaseFiles).toContain(file);
    await act(() => result.current.deleteUnansweredErasures());

    expect(mockDatabaseFiles).not.toContain(file);
    expect(result.current.hasUnansweredErasure).toBe(false);
  });

  it('does not repeat erasure when profile confirmation clears after the expiry reason', async () => {
    const { result, rerender } = await renderReady('profile-repeated-expiry');

    await rerender({
      profileId: 'profile-repeated-expiry',
      sessionExpiredReason: 'profile_erased',
    });
    await waitFor(() => {
      expect(mockDeleteDatabase).toHaveBeenCalledTimes(1);
      expect(result.current.state).toMatchObject({
        status: 'blocked',
        reason: 'profile-erased',
        cleanup: 'complete',
      });
    });
    await rerender({ profileId: undefined, sessionExpiredReason: 'profile_erased' });

    expect(mockDeleteDatabase).toHaveBeenCalledTimes(1);
    expect(result.current.state).toMatchObject({
      status: 'blocked',
      reason: 'profile-erased',
      cleanup: 'complete',
    });
  });

  it('does not reopen the erased profile during cleanup', async () => {
    const { result, rerender } = await renderReady('profile-concurrent-erasure');
    let finish: (() => void) | undefined;
    mockDeleteDatabase.mockReturnValueOnce(
      new Promise((resolve) => {
        finish = resolve;
      }),
    );
    await rerender({ profileId: undefined, sessionExpiredReason: 'profile_erased' });
    await waitFor(() => {
      expect(mockDeleteDatabase).toHaveBeenCalledTimes(1);
    });
    expect(result.current.state).toMatchObject({
      status: 'blocked',
      reason: 'profile-erased',
      cleanup: 'pending',
    });
    mockOpenDatabase.mockClear();

    await rerender({ profileId: 'profile-concurrent-erasure', sessionExpiredReason: undefined });
    await act(() => {
      finish?.();
    });

    await waitFor(() => {
      expect(result.current.state).toMatchObject({
        status: 'blocked',
        reason: 'profile-erased',
        cleanup: 'complete',
      });
    });
    expect(mockOpenDatabase).not.toHaveBeenCalled();
    expect(mockDeleteDatabase).toHaveBeenCalledTimes(1);
  });

  it('does not block a fresh login when the previous profile cleanup finishes', async () => {
    const { result, rerender } = await renderReady('profile-slow-erasure');
    let finish: (() => void) | undefined;
    mockDeleteDatabase.mockReturnValueOnce(
      new Promise((resolve) => {
        finish = resolve;
      }),
    );
    await rerender({ profileId: undefined, sessionExpiredReason: 'profile_erased' });
    await waitFor(() => {
      expect(mockDeleteDatabase).toHaveBeenCalledTimes(1);
    });
    await rerender({ profileId: 'fresh-profile', sessionExpiredReason: undefined });

    await act(() => {
      finish?.();
    });

    await waitFor(() => {
      expect(result.current.state).toMatchObject({
        status: 'ready',
        partition: { subject: 'fresh-profile' },
      });
    });
    expect(mockDeleteDatabase).toHaveBeenCalledTimes(1);
  });

  it('opens a fresh database after re-onboarding without an expiry event', async () => {
    const first = await renderReady('old-profile');
    const oldState = first.result.current.state;
    if (oldState.status !== 'ready') throw new Error('Expected a ready partition.');
    await first.rerender({ profileId: undefined, sessionExpiredReason: 'refresh_rejected' });
    await waitFor(() => {
      expect(first.result.current.state.status).toBe('blocked');
    });
    await first.unmount();

    const next = await renderReady('new-profile');
    const newState = next.result.current.state;
    if (newState.status !== 'ready') throw new Error('Expected a ready partition.');
    expect(newState.partition.storeName).not.toBe(oldState.partition.storeName);
    expect(mockOpenDatabase).toHaveBeenLastCalledWith(`${newState.partition.storeName}.db`);
    expect(mockDeleteDatabase).not.toHaveBeenCalled();
    const registry = storedRegistry();
    expect(registry).toContain('old-profile');
    expect(registry).toContain('new-profile');
  });

  it('blocks local data after an identity mismatch', async () => {
    const { result } = await renderReady('subject-mismatch');
    const error = new PersistenceIdentityMismatchError();

    await act(() => result.current.blockIdentityMismatch('subject-mismatch', error));

    expect(result.current.state).toEqual({ status: 'blocked', reason: 'identity-mismatch', error });
    expect(mockStoreClose).toHaveBeenCalledTimes(1);
  });

  it('closes a store that fails to initialize and reports the failure', async () => {
    const failure = new Error('disk full');
    mockStoreInitialize.mockRejectedValueOnce(failure);
    mockStoreClose.mockRejectedValueOnce(new Error('already closed'));

    const { result } = await renderLocalData({
      profileId: 'subject-failed',
      sessionExpiredReason: undefined,
    });

    await waitFor(() => {
      expect(result.current.state).toEqual({
        status: 'blocked',
        reason: 'initialization-failed',
        error: failure,
      });
    });
    expect(mockStoreClose).toHaveBeenCalledTimes(1);

    await act(() => {
      result.current.retry();
    });
    await waitFor(() => {
      expect(result.current.state.status).toBe('ready');
    });
  });

  it('reports why the partition stayed closed, without the profile or the database', async () => {
    const cause = new TypeError('no database for subject-reported');
    mockStoreInitialize.mockImplementationOnce(() => {
      const file = mockOpenDatabase.mock.lastCall?.[0] ?? '';
      return Promise.reject(
        Object.assign(new Error(`cannot open ${file}`, { cause }), { code: 'ERR_OPEN' }),
      );
    });

    const { result } = await renderLocalData({
      profileId: 'subject-reported',
      sessionExpiredReason: undefined,
    });
    await waitFor(() => {
      expect(result.current.state).toMatchObject({ reason: 'initialization-failed' });
    });

    expect(mockCaptureError).toHaveBeenCalledTimes(1);
    const [report, context] = mockCaptureError.mock.lastCall ?? [];
    expect(report?.name).toBe('Error ERR_OPEN, TypeError');
    expect(context).toEqual({ componentName: 'local data initialization-failed' });
    expect(report?.message).toBe('Local data is blocked.');
    expect(report?.cause).toBeUndefined();
  });

  it('opens the account and reports it when the list of accounts is damaged', async () => {
    const { rerender, result } = await renderReady('subject-before-damage');
    for (const key of [...mockSecureStore.keys()]) {
      if (REGISTRY_CHUNK.test(key)) mockSecureStore.set(key, 'not json');
    }

    await rerender({ profileId: 'subject-after-damage', sessionExpiredReason: undefined });

    await waitFor(() => {
      expect(result.current.state).toMatchObject({
        status: 'ready',
        partition: { subject: 'subject-after-damage' },
      });
    });
    expect(storedRegistry()).toContain('subject-after-damage');
    expect(mockCaptureError).toHaveBeenCalledTimes(1);
    expect(mockCaptureError.mock.lastCall?.[1]).toEqual({ componentName: 'local data registry' });
  });

  it('reports nothing when the session ends', async () => {
    const { result, rerender } = await renderReady('subject-not-reported');

    await rerender({ profileId: undefined, sessionExpiredReason: 'refresh_rejected' });
    await waitFor(() => {
      expect(result.current.state.status).toBe('blocked');
    });

    expect(mockCaptureError).not.toHaveBeenCalled();
  });

  it('ignores a transition that settles after unmount', async () => {
    let finishInitialize: () => void = () => undefined;
    mockStoreInitialize.mockReturnValueOnce(
      new Promise<void>((resolve) => {
        finishInitialize = resolve;
      }),
    );
    const { result, unmount } = await renderLocalData({
      profileId: 'subject-unmounted',
      sessionExpiredReason: undefined,
    });
    expect(result.current.state.status).toBe('initializing');

    await unmount();
    await act(() => {
      finishInitialize();
    });

    expect(mockStoreInitialize).toHaveBeenCalledTimes(1);
  });
});

it('retains a different account database if the subject changes during erasure', async () => {
  const { result } = await renderReady('subject-new-account');
  await expect(result.current.erase('subject-old-account')).rejects.toThrow(
    PersistenceIdentityMismatchError,
  );
  expect(mockDeleteDatabase).not.toHaveBeenCalled();
  expect(result.current.state).toMatchObject({
    status: 'ready',
    partition: { subject: 'subject-new-account' },
  });
});
