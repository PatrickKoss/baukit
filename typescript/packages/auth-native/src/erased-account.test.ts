// @vitest-environment jsdom
import { unverifiedTokenAccount } from '@baukit/api-runtime';
import {
  InMemoryScopedPersistenceRegistryStore,
  ScopedPersistenceLifecycle,
} from '@baukit/data-contracts';
import { useSessionPersistence, type PersistenceSession } from '@baukit/data-contracts/react';
import { act, renderHook, waitFor } from '@testing-library/react';
import { expect, it, vi } from 'vitest';

import { subscribeAccountState } from './account-state.js';
import { ClerkNativeClient } from './clerk.js';

const CLAIMS = { iss: 'https://clerk.example.test', sub: 'alice', sid: 'session-of-alice' };
const TOKEN = `header.${btoa(JSON.stringify({ ...CLAIMS, iat: 100, exp: 4_000_000_000 }))}.signature-of-alice`;

async function openAsAlice() {
  const client = new ClerkNativeClient();
  client.bind({
    subject: () => 'alice',
    getToken: () => Promise.resolve(TOKEN),
    signIn: () => Promise.resolve(true),
    signOut: () => Promise.resolve(),
  });
  await client.initialize();
  const erase = vi.fn((_partition: unknown) => Promise.resolve());
  const lifecycle = new ScopedPersistenceLifecycle({
    namespace: 'demo',
    registry: new InMemoryScopedPersistenceRegistryStore(),
    open: () => Promise.resolve({ close: () => Promise.resolve() }),
    erase,
    resetUserScopedState: () => undefined,
  });
  const initialProps: PersistenceSession = {
    profileId: 'profile-of-alice',
    sessionExpiredReason: undefined,
    account: unverifiedTokenAccount(TOKEN),
  };
  const { result, rerender } = renderHook(
    (session: PersistenceSession) => useSessionPersistence(lifecycle, session),
    { initialProps },
  );
  await waitFor(() => {
    expect(result.current.state.status).toBe('ready');
  });
  subscribeAccountState(client, ({ session, ended }) => {
    if (session !== undefined) return;
    act(() => {
      rerender({
        profileId: undefined,
        sessionExpiredReason: ended?.reason,
        erased: ended?.erased,
      });
    });
  });
  return { client, erase };
}

it('erases the data of the account that a refused request named, after Clerk reports nobody', async () => {
  const { client, erase } = await openAsAlice();

  await client.clearSession({
    reason: 'profile_erased',
    erased: { account: unverifiedTokenAccount(TOKEN) },
  });

  await waitFor(() => {
    expect(erase).toHaveBeenCalledExactlyOnceWith(
      expect.objectContaining({ subject: 'profile-of-alice' }),
    );
  });
});
