import { describe, expect, it } from 'vitest';

import { createAccountSession, isAccountChanged } from './account.js';
import { FakeSignInClient, signedIn, unauthorized } from './test-support/accounts.js';

describe('requests of one account', () => {
  it('sends nothing after sign-out or for another account', async () => {
    const { client, server, api, account } = signedIn('alice');

    await client.signOut();
    await expect(api('/me')).rejects.toThrow();
    client.switchTo('bob');
    await expect(api('/me')).rejects.toThrow();
    await expect(account.accessToken()).rejects.toSatisfy(isAccountChanged);

    expect(server.requests).toEqual([]);
  });

  it('refreshes the token of the same account and repeats the read', async () => {
    const { client, server, api } = signedIn('alice');
    const read = server.hold('alice GET /me');
    const user = api('/me');
    await read.arrived;
    const before = client.session()?.accessToken;
    read.answer(unauthorized('unauthorized'));

    await expect((await user).json()).resolves.toEqual({ id: 'alice' });
    expect(client.session()?.accessToken).not.toBe(before);
  });

  it('works again when the same account signs back in', async () => {
    const { client, api } = signedIn('alice');
    await client.signOut();
    client.switchTo('alice');

    await expect((await api('/me')).json()).resolves.toEqual({ id: 'alice' });
  });

  it('drops the refreshed token when the account changes during the refresh', async () => {
    const { client, server, api } = signedIn('alice');
    const read = server.hold('alice GET /me');
    const user = expect(api('/me')).rejects.toThrow();
    await read.arrived;
    client.beforeToken = () => {
      client.switchTo('bob');
      return Promise.resolve();
    };
    read.answer(unauthorized('unauthorized'));
    await user;

    expect(server.requests).toEqual(['alice GET /me']);
    expect(client.session()?.subject).toBe('bob');
  });

  it('ends its own session when the profile is erased', async () => {
    const { client, server, api } = signedIn('alice');
    const read = server.hold('alice GET /me');
    const user = expect(api('/me')).rejects.toThrow();
    await read.arrived;
    read.answer(unauthorized('profile_erased'));
    await user;

    expect(client.session()).toBeUndefined();
  });

  it('signs out only its own account', async () => {
    const client = new FakeSignInClient();
    client.switchTo('alice');
    const alice = createAccountSession(client, 'alice');
    client.switchTo('bob');

    await expect(alice.signOut()).resolves.toBeUndefined();
    expect(client.session()?.subject).toBe('bob');
    await expect(createAccountSession(client, 'bob').signOut()).resolves.toEqual({
      providerLogout: 'completed',
    });
    expect(client.session()).toBeUndefined();
  });
});
