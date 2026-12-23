import { describe, expect, it, vi } from 'vitest';

import {
  subscribeAccountState,
  type AccountState,
  type AccountStateClient,
} from './account-state.js';
import { clerkWithHeldStorage, oidcSignedInAsAlice } from './test-support/sign-in-clients.js';

const ERASURE = { reason: 'profile_erased', erased: { profileId: 'alice' } } as const;
const REASONS = ['refresh_rejected', 'profile_erased'] as const;

function named({ session, ended }: AccountState): string {
  return session?.subject ?? ended?.reason ?? 'nobody';
}

function statesOf(client: AccountStateClient) {
  const states: string[] = [];
  const unsubscribe = subscribeAccountState(client, (state) => states.push(named(state)));
  return { states, unsubscribe };
}

describe('the account state of an OIDC client', () => {
  it.each(REASONS)('tells %s, then the next account', async (reason) => {
    const { client, refuseRefresh, whileBobSignsIn } = await oidcSignedInAsAlice();
    const { states } = statesOf(client);

    const { held, ending, signingIn } = await whileBobSignsIn(() =>
      reason === 'profile_erased' ? client.clearSession(ERASURE) : refuseRefresh(),
    );
    held.settle();
    await Promise.all([ending, signingIn]);

    expect(states).toEqual(['alice', 'nobody', reason, 'bob']);
  });

  it('keeps the end when the client says again that nobody is signed in', async () => {
    const { client } = await oidcSignedInAsAlice();
    const { states } = statesOf(client);
    await client.clearSession(ERASURE);

    await client.clearSession();

    expect(states.at(-1)).toBe('profile_erased');
  });

  it('forgets the end after the next session and its sign-out', async () => {
    const { client } = await oidcSignedInAsAlice();
    const { states } = statesOf(client);
    await client.clearSession(ERASURE);
    await client.signIn();

    await client.signOut();

    expect(states).toEqual(['alice', 'nobody', 'profile_erased', 'alice', 'nobody']);
  });

  it('keeps the end of a saved session that the provider refuses at the start', async () => {
    const { restartRefused } = await oidcSignedInAsAlice();
    const client = restartRefused();
    const { states } = statesOf(client);

    await expect(client.initialize()).resolves.toBeUndefined();

    expect(states).toEqual(['nobody', 'alice', 'nobody', 'refresh_rejected']);
  });

  it('tells nothing after the unsubscribe', async () => {
    const { client } = await oidcSignedInAsAlice();
    const { states, unsubscribe } = statesOf(client);

    unsubscribe();
    await client.clearSession(ERASURE);

    expect(states).toEqual(['alice']);
  });
});

it.each(REASONS)('tells %s of a Clerk client, then the next account', async (reason) => {
  const { client, sdk, erased } = await clerkWithHeldStorage();
  const { states } = statesOf(client);
  sdk.isRevoked = reason === 'refresh_rejected';
  const ending = sdk.isRevoked
    ? client.accessToken({ forceRefresh: true })
    : client.clearSession(ERASURE);
  await vi.waitFor(() => {
    expect(states.at(-1)).toBe(reason);
  });
  Object.assign(sdk, { user: 'bob', isRevoked: false });

  const signingIn = client.signIn();
  erased.settle();
  await Promise.all([ending, signingIn]);

  expect(states).toEqual(['alice', 'nobody', reason, 'bob']);
});

it('drops an end that arrives while the client has a session', async () => {
  const { client } = await oidcSignedInAsAlice();
  const states: string[] = [];
  let expire = (): void => undefined;
  subscribeAccountState(
    {
      session: () => client.session(),
      subscribe: (listener) => client.subscribe(listener),
      subscribeSessionExpired: (listener) => {
        expire = () => {
          listener({ type: 'session-expired', reason: 'refresh_rejected' });
        };
        return () => undefined;
      },
    },
    (state) => states.push(named(state)),
  );

  expire();

  expect(states).toEqual(['alice']);
});
