// @vitest-environment jsdom
import { act, cleanup, renderHook, waitFor } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';

import {
  InMemoryScopedPersistenceRegistryStore,
  PersistenceIdentityMismatchError,
  ScopedPersistenceLifecycle,
} from './index.js';
import { useSessionPersistence, type PersistenceSession } from './react.js';

function setUp(profileId: string | undefined, accountKey?: string) {
  const close = vi.fn(() => Promise.resolve());
  const erase = vi.fn((_partition: unknown) => Promise.resolve());
  const lifecycle = new ScopedPersistenceLifecycle({
    namespace: 'demo',
    registry: new InMemoryScopedPersistenceRegistryStore(),
    open: () => Promise.resolve({ close }),
    erase,
    resetUserScopedState: () => undefined,
  });
  const initialProps: PersistenceSession = {
    profileId,
    sessionExpiredReason: undefined,
    accountKey,
  };
  const hook = renderHook(
    (session: PersistenceSession) => useSessionPersistence(lifecycle, session),
    { initialProps },
  );
  return { ...hook, close, erase };
}

async function ready(profileId: string) {
  const hook = setUp(profileId);
  await waitFor(() => {
    expect(hook.result.current.state).toMatchObject({ partition: { subject: profileId } });
  });
  return hook;
}

afterEach(cleanup);

describe('useSessionPersistence', () => {
  it('opens the profile and closes it on sign-out', async () => {
    const { result, rerender, close } = await ready('profile-a');

    rerender({ profileId: undefined, sessionExpiredReason: undefined });
    expect(result.current.state.status).toBe('signed-out');
    await waitFor(() => {
      expect(close).toHaveBeenCalledOnce();
    });
  });

  it.each([
    ['signed_out', { status: 'signed-out' }],
    ['account_changed', { status: 'signed-out' }],
    ['refresh_rejected', { reason: 'session-expired' }],
    ['refresh_unavailable', { reason: 'session-expired' }],
    ['profile_erased', { reason: 'profile-erased', cleanup: 'complete' }],
  ] as const)('follows the end reason %s', async (sessionExpiredReason, expected) => {
    const { result, rerender, erase } = await ready('profile-a');

    rerender({ profileId: undefined, sessionExpiredReason });

    await waitFor(() => {
      expect(result.current.state).toMatchObject(expected);
    });
    expect(erase).toHaveBeenCalledTimes(sessionExpiredReason === 'profile_erased' ? 1 : 0);
  });

  it.each([undefined, 'signed_out', 'refresh_rejected'] as const)(
    'keeps the data of the account before when the next one is erased, after %s',
    async (sessionExpiredReason) => {
      const { result, rerender, erase } = setUp('profile-b', 'account-b');
      await waitFor(() => {
        expect(result.current.state.status).toBe('ready');
      });
      rerender({ profileId: undefined, sessionExpiredReason, accountKey: undefined });
      rerender({ profileId: undefined, sessionExpiredReason: undefined, accountKey: 'account-a' });

      rerender({
        profileId: undefined,
        sessionExpiredReason: 'profile_erased',
        accountKey: undefined,
      });

      await waitFor(() => {
        expect(result.current.state.status).toBe('signed-out');
      });
      expect(erase).not.toHaveBeenCalled();
    },
  );

  it('erases the last profile when its own account signs in again and is erased', async () => {
    const { result, rerender, erase } = setUp('profile-a', 'account-a');
    await waitFor(() => {
      expect(result.current.state.status).toBe('ready');
    });
    rerender({ profileId: undefined, sessionExpiredReason: undefined, accountKey: undefined });
    rerender({ profileId: undefined, sessionExpiredReason: undefined, accountKey: 'account-a' });
    rerender({ profileId: undefined, sessionExpiredReason: 'profile_erased' });

    await waitFor(() => {
      expect(result.current.state).toMatchObject({ reason: 'profile-erased', cleanup: 'complete' });
    });
    expect(erase).toHaveBeenCalledExactlyOnceWith(
      expect.objectContaining({ subject: 'profile-a' }),
    );
  });

  it('never shows the partition of the previous profile', async () => {
    const { result, rerender } = await ready('profile-a');
    const seen: unknown[] = [];

    rerender({ profileId: 'profile-b', sessionExpiredReason: undefined });
    seen.push(result.current.state);

    expect(seen).not.toContainEqual(expect.objectContaining({ status: 'ready' }));
    await waitFor(() => {
      expect(result.current.state).toMatchObject({ partition: { subject: 'profile-b' } });
    });
  });

  it('erases only the active profile', async () => {
    const { result, erase } = await ready('profile-a');

    await expect(result.current.erase('profile-b')).rejects.toThrow(
      PersistenceIdentityMismatchError,
    );
    expect(erase).not.toHaveBeenCalled();

    await act(() => result.current.erase('profile-a'));
    expect(erase).toHaveBeenCalledOnce();
    expect(result.current.state.status).toBe('signed-out');
  });

  it('clears and blocks on request', async () => {
    const { result } = await ready('profile-a');
    const error = new PersistenceIdentityMismatchError();

    await act(() => result.current.blockIdentityMismatch('profile-a', error));
    expect(result.current.state).toEqual({ status: 'blocked', reason: 'identity-mismatch', error });

    await act(() => result.current.clear());
    expect(result.current.state.status).toBe('signed-out');
  });
});
