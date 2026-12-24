import type { ClearSessionOptions } from '@baukit/api-runtime';
import { describe, expect, expectTypeOf, it, vi } from 'vitest';

import { ClerkNativeClient } from './clerk.js';
import {
  clerkWithHeldStorage,
  deferred,
  oidcSignedInAsAlice,
  token,
} from './test-support/sign-in-clients.js';

const ERASURE = { reason: 'profile_erased', erased: { profileId: 'alice' } } as const;

async function clerkSignedInAsAlice() {
  const sdk = { user: 'alice', answer: deferred() };
  const client = new ClerkNativeClient();
  client.bind({
    subject: () => sdk.user,
    getToken: () => Promise.resolve(token(sdk.user)),
    signIn: () => Promise.resolve(true),
    signOut: () => sdk.answer.promise,
  });
  await client.initialize();
  return { client, sdk };
}

it.each(['refresh_rejected', 'profile_erased'] as const)(
  'reports %s of a Clerk session before the next account signs in',
  async (reason) => {
    const { client, sdk, erased } = await clerkWithHeldStorage();
    const seen: (string | undefined)[] = [];
    client.subscribe((session) => seen.push(session?.subject));
    client.subscribeSessionExpired((event) => seen.push(event.reason));
    sdk.isRevoked = reason === 'refresh_rejected';
    const ending = sdk.isRevoked
      ? client.accessToken({ forceRefresh: true })
      : client.clearSession(ERASURE);
    await vi.waitFor(() => {
      expect(client.session()).toBeUndefined();
    });
    Object.assign(sdk, { user: 'bob', isRevoked: false });
    const signingIn = client.signIn();
    await vi.waitFor(() => {
      expect(client.session()?.subject).toBe('bob');
    });

    erased.settle();

    await Promise.all([ending, signingIn]);
    expect(seen).toEqual([undefined, reason, 'bob']);
  },
);

describe('Clerk sign-out that is answered late', () => {
  it.each([
    ['confirms the end', 'settle', 'completed'],
    ['fails', 'fail', 'failed'],
  ] as const)('keeps the next account when it %s', async (_what, end, providerLogout) => {
    const { client, sdk } = await clerkSignedInAsAlice();
    const signingOut = client.signOut();
    await client.clearSession(ERASURE);
    sdk.user = 'bob';
    await client.signIn();
    const changes = vi.fn();
    client.subscribe(changes);

    sdk.answer[end]();

    await expect(signingOut).resolves.toEqual({ providerLogout });
    expect(client.session()?.subject).toBe('bob');
    await expect(client.accessToken()).resolves.toBe(token('bob'));
    expect(changes).not.toHaveBeenCalled();
  });

  it('keeps an account that the SDK changed to on its own', async () => {
    const { client, sdk } = await clerkSignedInAsAlice();
    const signingOut = client.signOut();
    await Promise.resolve();
    sdk.user = 'bob';
    await client.accessToken();

    sdk.answer.settle();

    await signingOut;
    expect(client.session()?.subject).toBe('bob');
  });

  it('signs out when a token of the same account arrives first', async () => {
    const { client, sdk } = await clerkSignedInAsAlice();
    const signingOut = client.signOut();
    await client.accessToken({ forceRefresh: true });

    sdk.answer.settle();

    await signingOut;
    expect(client.session()).toBeUndefined();
  });
});

describe('OIDC session end that secure storage answers late', () => {
  it('does not bring back the old account over the next one when the delete fails', async () => {
    const { client, whileBobSignsIn } = await oidcSignedInAsAlice();
    const { held, ending, signingIn } = await whileBobSignsIn(() => client.signOut());
    const rejected = expect(ending).rejects.toMatchObject({ code: 'storage_failed' });

    held.fail();

    await Promise.all([rejected, signingIn]);
    expect(client.session()?.subject).toBe('bob');
  });

  it.each(['refresh_rejected', 'profile_erased'] as const)(
    'reports %s before the next account signs in',
    async (reason) => {
      const { client, refuseRefresh, whileBobSignsIn } = await oidcSignedInAsAlice();
      const seen: (string | undefined)[] = [];
      client.subscribe((session) => seen.push(session?.subject));
      client.subscribeSessionExpired((event) => seen.push(event.reason));
      const { held, ending, signingIn } = await whileBobSignsIn(() =>
        reason === 'profile_erased' ? client.clearSession(ERASURE) : refuseRefresh(),
      );

      held.settle();

      await Promise.all([ending, signingIn]);
      expect(seen).toEqual([undefined, reason, 'bob']);
    },
  );

  it('reports the erased profile when the device cannot delete its session', async () => {
    const { client, removal } = await oidcSignedInAsAlice();
    const expired = vi.fn();
    client.subscribeSessionExpired(expired);
    const held = deferred();
    removal.answer = held.promise;
    const ending = client.clearSession(ERASURE);

    held.fail();

    await expect(ending).rejects.toMatchObject({ code: 'storage_failed' });
    expect(expired).toHaveBeenCalledExactlyOnceWith({ type: 'session-expired', ...ERASURE });
  });

  it('still reports the erased profile, whose local data has to go', async () => {
    const { client, whileBobSignsIn } = await oidcSignedInAsAlice();
    const expired = vi.fn();
    client.subscribeSessionExpired(expired);
    const { held, ending, signingIn } = await whileBobSignsIn(() => client.clearSession(ERASURE));

    held.settle();

    await Promise.all([ending, signingIn]);
    expect(client.session()?.subject).toBe('bob');
    expect(expired).toHaveBeenCalledWith({ type: 'session-expired', ...ERASURE });
  });
});

it.each([
  ['OIDC', async () => (await oidcSignedInAsAlice()).client],
  ['Clerk', async () => (await clerkSignedInAsAlice()).client],
] as const)(
  'ends the %s session of a caller without types that names nobody',
  async (_name, signedIn) => {
    const client = await signedIn();
    const expired = vi.fn();
    client.subscribeSessionExpired(expired);

    const options = { reason: 'profile_erased' as const };
    expectTypeOf(options).not.toExtend<ClearSessionOptions>();
    const untyped: { clearSession(options: object): Promise<void> } = client;
    await untyped.clearSession(options);

    expect(client.session()).toBeUndefined();
    expect(expired).toHaveBeenCalledExactlyOnceWith({
      type: 'session-expired',
      reason: 'profile_erased',
    });
  },
);
