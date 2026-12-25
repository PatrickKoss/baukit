// @vitest-environment jsdom
import { unverifiedTokenAccount } from '@baukit/api-runtime';
import {
  BrowserSessionClient,
  type SessionChannel,
  type SessionExpiredEvent,
} from '@baukit/auth-web';
import {
  InMemoryScopedPersistenceRegistryStore,
  ScopedPersistenceLifecycle,
} from '@baukit/data-contracts';
import { useSessionPersistence, type PersistenceSession } from '@baukit/data-contracts/react';
import { act, cleanup, renderHook, waitFor } from '@testing-library/react';
import { useEffect, useState } from 'react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';

const PREFIX = 'demo:oidc';
const CLAIMS = { iss: 'https://identity.example.test', sub: 'alice', sid: 'session-of-alice' };
const TOKEN = `header.${btoa(JSON.stringify({ ...CLAIMS, iat: 100, exp: 4_000_000_000 }))}.signature-of-alice`;
const ACCOUNT = unverifiedTokenAccount(TOKEN);

/** Sends a message to every other tab in a task of its own, as `BroadcastChannel` does. */
function tabChannels(): () => SessionChannel {
  const tabs = new Set<(message: unknown) => void>();
  return () => {
    let own: ((message: unknown) => void) | undefined;
    return {
      postMessage: (message) => {
        for (const listener of tabs) {
          if (listener !== own) setTimeout(listener, 0, structuredClone(message));
        }
      },
      subscribe: (listener) => {
        own = listener;
        tabs.add(listener);
      },
      close: () => {
        if (own !== undefined) tabs.delete(own);
      },
    };
  };
}

function signedInTabs(): () => BrowserSessionClient {
  localStorage.setItem(`${PREFIX}:account`, JSON.stringify({ subject: 'alice', signedInAt: 1 }));
  const openChannel = tabChannels();
  return () =>
    new BrowserSessionClient(
      {
        apiBaseUrl: 'https://api.example.test',
        issuer: CLAIMS.iss,
        clientId: 'demo-web',
        redirectUri: 'https://app.example.test/',
        storageKeyPrefix: PREFIX,
      },
      {
        fetch: () => Promise.resolve(new Response(null, { status: 204 })),
        crypto: globalThis.crypto,
        localStorage,
        sessionStorage,
        currentUrl: () => 'https://app.example.test/',
        navigate: () => undefined,
        replaceUrl: () => undefined,
        now: () => Date.now(),
        openChannel,
      },
    );
}

/** An app that keeps only the last end of the session. */
async function openAsAlice(client: BrowserSessionClient) {
  const erase = vi.fn((_partition: unknown) => Promise.resolve());
  const lifecycle = new ScopedPersistenceLifecycle({
    namespace: 'demo',
    registry: new InMemoryScopedPersistenceRegistryStore(),
    open: () => Promise.resolve({ close: () => Promise.resolve() }),
    erase,
    resetUserScopedState: () => undefined,
  });
  const events: SessionExpiredEvent[] = [];
  const { result } = renderHook(() => {
    const [ended, setEnded] = useState<SessionExpiredEvent>();
    useEffect(
      () =>
        client.subscribeSessionExpired((event) => {
          events.push(event);
          setEnded(event);
        }),
      [],
    );
    const session: PersistenceSession = {
      profileId: ended === undefined ? 'profile-of-alice' : undefined,
      sessionExpiredReason: ended?.reason,
      account: ACCOUNT,
      erased: ended?.erased,
      client,
    };
    return { ended, persistence: useSessionPersistence(lifecycle, session) };
  });
  await waitFor(() => {
    expect(result.current.persistence.state.status).toBe('ready');
  });
  return { result, erase, events, lifecycle };
}

beforeEach(() => {
  localStorage.clear();
});
afterEach(cleanup);

it('erases the data of an account that another tab names when a third one signs out before the render', async () => {
  const openTab = signedInTabs();
  const [client, starting, leaving] = [openTab(), openTab(), openTab()];
  const { result, erase, events, lifecycle } = await openAsAlice(client);

  await act(async () => {
    const signOut = leaving.logout({ endIdpSession: false });
    starting.clearSession({ reason: 'profile_erased', erased: { account: ACCOUNT } });
    await signOut;
    await waitFor(() => {
      expect(events).toHaveLength(2);
    });
  });

  expect(events).toEqual([
    expect.objectContaining({ reason: 'profile_erased', erased: { account: ACCOUNT } }),
    expect.objectContaining({ reason: 'signed_out' }),
  ]);
  expect(result.current.ended?.reason).toBe('signed_out');
  await lifecycle.listSignedOutPartitions();
  expect(erase).toHaveBeenCalledExactlyOnceWith(
    expect.objectContaining({ subject: 'profile-of-alice' }),
  );
});
