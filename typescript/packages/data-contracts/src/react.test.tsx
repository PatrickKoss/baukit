// @vitest-environment jsdom
import { act, cleanup, renderHook, waitFor } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';

import {
  InMemoryScopedPersistenceRegistryStore,
  PersistenceIdentityMismatchError,
  ScopedPersistenceLifecycle,
} from './index.js';
import {
  useSessionPersistence,
  type PersistenceSession,
  type SessionExpiryClient,
} from './react.js';

const POLL_MS = 1;
const TOKEN = { issuer: 'https://issuer.example.test', tokenIssuedAt: 100, tokenId: 'token' };
const ACCOUNT_A = { ...TOKEN, subject: 'account-a' };
const ACCOUNT_B = { ...TOKEN, subject: 'account-b' };

function waitUntil(check: () => void): Promise<void> {
  return waitFor(check, { interval: POLL_MS });
}

function setUp(
  profileId: string | undefined,
  account?: PersistenceSession['account'],
  client?: SessionExpiryClient,
) {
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
    account,
    client,
  };
  const hook = renderHook(
    (session: PersistenceSession) => useSessionPersistence(lifecycle, session),
    { initialProps },
  );
  return { ...hook, close, erase };
}

async function ready(profileId: string, account?: PersistenceSession['account']) {
  const hook = setUp(profileId, account);
  await waitUntil(() => {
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
    await waitUntil(() => {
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

    await waitUntil(() => {
      expect(result.current.state).toMatchObject(expected);
    });
    expect(erase).toHaveBeenCalledTimes(sessionExpiredReason === 'profile_erased' ? 1 : 0);
  });

  it.each([undefined, 'signed_out', 'refresh_rejected'] as const)(
    'keeps the data of the account before when the next one is erased, after %s',
    async (sessionExpiredReason) => {
      const { result, rerender, erase } = setUp('profile-b', ACCOUNT_B);
      await waitUntil(() => {
        expect(result.current.state.status).toBe('ready');
      });
      rerender({ profileId: undefined, sessionExpiredReason });
      rerender({ profileId: undefined, sessionExpiredReason: undefined });
      const erased = { account: ACCOUNT_A };

      rerender({ profileId: undefined, sessionExpiredReason: 'profile_erased', erased });

      await waitUntil(() => {
        expect(result.current.state.status).toBe('signed-out');
      });
      expect(erase).not.toHaveBeenCalled();
    },
  );

  it.each([
    ['its own account signs in again', { account: ACCOUNT_A }],
    ['its request knew the profile', { profileId: 'profile-a' }],
  ])('erases the last profile when %s and is erased', async (_name, erased) => {
    const { result, rerender, erase } = setUp('profile-a', ACCOUNT_A);
    await waitUntil(() => {
      expect(result.current.state.status).toBe('ready');
    });
    rerender({ profileId: undefined, sessionExpiredReason: undefined });
    rerender({ profileId: undefined, sessionExpiredReason: 'profile_erased', erased });

    await waitUntil(() => {
      expect(erase).toHaveBeenCalledExactlyOnceWith(
        expect.objectContaining({ subject: 'profile-a' }),
      );
    });
  });

  it('keeps the open profile of a tab when another profile was erased', async () => {
    const { result, rerender, erase } = setUp('profile-b', ACCOUNT_B);
    await waitUntil(() => {
      expect(result.current.state.status).toBe('ready');
    });

    const erased = { profileId: 'profile-a', account: ACCOUNT_A };
    rerender({ profileId: undefined, sessionExpiredReason: 'profile_erased', erased });

    await waitUntil(() => {
      expect(result.current.state.status).toBe('signed-out');
    });
    expect(erase).not.toHaveBeenCalled();
  });

  it('never shows the partition of the previous profile', async () => {
    const { result, rerender } = await ready('profile-a');
    const seen: unknown[] = [];

    rerender({ profileId: 'profile-b', sessionExpiredReason: undefined });
    seen.push(result.current.state);

    expect(seen).not.toContainEqual(expect.objectContaining({ status: 'ready' }));
    await waitUntil(() => {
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

  describe('with the sign-in client', () => {
    type Listener = Parameters<SessionExpiryClient['subscribeSessionExpired']>[0];
    const ERASED = { profileId: 'profile-a', account: ACCOUNT_A };
    const NOBODY = { profileId: undefined, sessionExpiredReason: undefined };

    async function readyWithClient(profileId: string, account: PersistenceSession['account']) {
      const listeners = new Set<Listener>();
      const client: SessionExpiryClient = {
        subscribeSessionExpired: (listener) => {
          listeners.add(listener);
          return () => listeners.delete(listener);
        },
      };
      const hook = setUp(profileId, account, client);
      await waitUntil(() => {
        expect(hook.result.current.state.status).toBe('ready');
      });
      const end = (event: Parameters<Listener>[0]) => {
        for (const listener of listeners) listener(event);
      };
      return { ...hook, client, end, listeners };
    }

    it('erases the profile whose end was never rendered and keeps the next one', async () => {
      const { result, rerender, erase, client, end } = await readyWithClient(
        'profile-a',
        ACCOUNT_A,
      );

      act(() => {
        end({ reason: 'profile_erased', erased: ERASED });
        rerender({ ...NOBODY, client });
      });
      rerender({ ...NOBODY, profileId: 'profile-b', account: ACCOUNT_B, client });

      await waitUntil(() => {
        expect(result.current.state).toMatchObject({
          status: 'ready',
          partition: { subject: 'profile-b' },
        });
      });
      expect(erase).toHaveBeenCalledExactlyOnceWith(
        expect.objectContaining({ subject: 'profile-a' }),
      );
    });

    it('erases an open profile that the event names only by its account', async () => {
      const { result, rerender, erase, client, end } = await readyWithClient(
        'profile-a',
        ACCOUNT_A,
      );

      act(() => {
        end({ reason: 'profile_erased', erased: { account: ACCOUNT_A } });
        rerender({ ...NOBODY, client });
      });
      rerender({ ...NOBODY, profileId: 'profile-b', account: ACCOUNT_B, client });

      await waitUntil(() => {
        expect(result.current.state).toMatchObject({
          status: 'ready',
          partition: { subject: 'profile-b' },
        });
      });
      expect(erase).toHaveBeenCalledExactlyOnceWith(
        expect.objectContaining({ subject: 'profile-a' }),
      );
    });

    it('deletes once when the end is rendered too', async () => {
      const { result, rerender, erase, client, end } = await readyWithClient(
        'profile-a',
        ACCOUNT_A,
      );

      act(() => {
        end({ reason: 'profile_erased', erased: ERASED });
      });
      rerender({ ...NOBODY, sessionExpiredReason: 'profile_erased', erased: ERASED, client });

      await waitUntil(() => {
        expect(result.current.state).toMatchObject({
          reason: 'profile-erased',
          cleanup: 'complete',
        });
      });
      expect(erase).toHaveBeenCalledOnce();
    });

    it('neither closes nor erases the next profile when the end is told again', async () => {
      const { result, rerender, erase, close, client, end } = await readyWithClient(
        'profile-a',
        ACCOUNT_A,
      );
      act(() => {
        end({ reason: 'profile_erased', erased: ERASED });
      });
      rerender({ ...NOBODY, profileId: 'profile-b', account: ACCOUNT_B, client });
      await waitUntil(() => {
        expect(result.current.state).toMatchObject({ partition: { subject: 'profile-b' } });
      });

      await act(async () => {
        end({ reason: 'profile_erased', erased: ERASED });
        await new Promise((resolve) => setTimeout(resolve, 0));
      });

      expect(result.current.state).toMatchObject({
        status: 'ready',
        partition: { subject: 'profile-b' },
      });
      expect(close).toHaveBeenCalledOnce();
      expect(erase).toHaveBeenCalledOnce();
    });

    it.each([
      ['profile', true, { profileId: 'profile-a' }],
      ['profile', false, { profileId: 'profile-a' }],
      ['account', true, { account: ACCOUNT_A }],
      ['account', false, { account: ACCOUNT_A }],
    ] as const)(
      'erases the %s of an end after a rendered sign-out, with the client: %s',
      async (_name, hasClient, erased) => {
        const { result, rerender, erase, close, client, end } = hasClient
          ? await readyWithClient('profile-a', ACCOUNT_A)
          : { ...(await ready('profile-a', ACCOUNT_A)), client: undefined, end: () => undefined };
        rerender({ ...NOBODY, client });
        await waitUntil(() => {
          expect(close).toHaveBeenCalledOnce();
        });
        expect(result.current.state.status).toBe('signed-out');
        expect(erase).not.toHaveBeenCalled();

        act(() => {
          end({ reason: 'profile_erased', erased });
          rerender({ ...NOBODY, sessionExpiredReason: 'profile_erased', erased, client });
        });

        await waitUntil(() => {
          expect(erase).toHaveBeenCalledExactlyOnceWith(
            expect.objectContaining({ subject: 'profile-a' }),
          );
        });
      },
    );

    it('leaves every other end to the rendered session', async () => {
      const { result, end } = await readyWithClient('profile-a', ACCOUNT_A);

      act(() => {
        end({ reason: 'refresh_rejected' });
      });

      expect(result.current.state.status).toBe('ready');
    });

    it('stops listening when it unmounts', async () => {
      const { unmount, listeners } = await readyWithClient('profile-a', ACCOUNT_A);

      unmount();

      expect(listeners.size).toBe(0);
    });
  });
});
