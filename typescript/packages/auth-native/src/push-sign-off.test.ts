import { describe, expect, it, vi } from 'vitest';

import {
  PushRegistration,
  createAccountSession,
  type PushDeviceApi,
  type PushDeviceSignOff,
} from './account.js';
import { NativeOidcClient } from './index.js';
import { FakePushServer, held, memoryTokens, settle, signedIn } from './test-support/accounts.js';

const TOKEN = 'ExpoPushToken[device]';
const REPLACED_TOKEN = 'ExpoPushToken[replaced]';
const INSTALL_SECRET = 'install-secret-0123456789abcdef';

function setup(stored: string | null = null) {
  const tokens = memoryTokens(stored);
  const push = new PushRegistration({
    source: { platform: 'android', currentToken: () => Promise.resolve(TOKEN) },
    tokens,
    installSecret: () => Promise.resolve(INSTALL_SECRET),
  });
  const server = new FakePushServer();
  const signOff = vi.fn((_device: PushDeviceSignOff) => {
    server.owner = undefined;
    return Promise.resolve();
  });
  return { push, tokens, server, api: { signOff }, signOff };
}

/** Signs alice in, registers the device for her and signs her out while the server is unreachable. */
async function signedOutOffline() {
  const { client, account: alice, switchTo } = signedIn('alice');
  const { push, tokens, server, api, signOff } = setup();
  await push.register(alice, server.api(alice));
  await push.unregister(alice, {
    ...server.api(alice),
    unregister: () => Promise.reject(new Error('offline')),
  });
  await alice.signOut();
  expect(client.session()).toBeUndefined();
  expect(server.owner).toBe('alice');
  return { tokens, server, api, signOff, switchTo };
}

function restartedApp(tokens: ReturnType<typeof memoryTokens>, currentToken = TOKEN) {
  return new PushRegistration({
    source: { platform: 'android', currentToken: () => Promise.resolve(currentToken) },
    tokens,
    installSecret: () => Promise.resolve(INSTALL_SECRET),
  });
}

function expiredClient() {
  const session = { subject: 'alice', accessToken: 'expired', issuedAt: 0, expiresAt: 500 };
  const values = new Map([['app.session', JSON.stringify(session)]]);
  return new NativeOidcClient(
    {
      issuer: 'https://identity.example.test',
      clientId: 'mobile',
      redirectUri: 'product://oauth',
      storageKeyPrefix: 'app',
    },
    {
      fetch: () => Promise.reject(new Error('unused')),
      storage: {
        get: (key) => Promise.resolve(values.get(key) ?? null),
        set: (key, value) => {
          values.set(key, value);
          return Promise.resolve();
        },
        delete: (key) => {
          values.delete(key);
          return Promise.resolve();
        },
      },
      browser: {
        authorize: () => Promise.reject(new Error('unused')),
        endSession: () => Promise.resolve(true),
      },
      now: () => 1_000,
    },
  );
}

describe('PushRegistration.signOff', () => {
  it('removes the device when the sign-in client reports an expired session', async () => {
    const { push, tokens, server, api, signOff } = setup();
    const client = expiredClient();
    await client.initialize();
    const alice = createAccountSession(client, 'alice');
    await push.register(alice, {
      register: () => {
        server.owner = 'alice';
        return Promise.resolve();
      },
      unregister: () => Promise.reject(new Error('unused')),
    });
    const signedOff: Promise<void>[] = [];
    client.subscribeSessionExpired(() => signedOff.push(push.signOff(api)));

    await expect(client.accessToken()).resolves.toBeUndefined();
    await Promise.all(signedOff);

    expect(signOff).toHaveBeenCalledExactlyOnceWith({
      token: TOKEN,
      installSecret: INSTALL_SECRET,
    });
    expect(server.owner).toBeUndefined();
    expect(tokens.value()).toBeNull();
  });

  it('keeps the token after a failed request and tries again at the next call', async () => {
    const { push, tokens, api, signOff } = setup(TOKEN);
    await push.signOff({ signOff: () => Promise.reject(new Error('offline')) });
    expect(tokens.value()).toBe(TOKEN);

    await push.signOff(api);
    await push.signOff(api);
    expect(signOff).toHaveBeenCalledOnce();
    expect(tokens.value()).toBeNull();
  });

  it('removes the device at the next start after an offline sign-out', async () => {
    const { tokens, server, api, signOff } = await signedOutOffline();

    await restartedApp(tokens).signOff(api);

    expect(signOff).toHaveBeenCalledExactlyOnceWith({
      token: TOKEN,
      installSecret: INSTALL_SECRET,
    });
    expect(server.owner).toBeUndefined();
    expect(tokens.value()).toBeNull();
  });

  it.each([
    ['the same token', TOKEN, {}],
    ['a changed token', REPLACED_TOKEN, { previousToken: TOKEN }],
  ])('registers the next account with %s after an offline sign-out', async (_name, token, sent) => {
    const { tokens, server, api, signOff, switchTo } = await signedOutOffline();
    const bob = switchTo('bob');
    const bobApi = server.api(bob);
    const register = vi.fn<PushDeviceApi['register']>((device) => bobApi.register(device));
    const push = restartedApp(tokens, token);
    await push.register(bob, { ...bobApi, register });
    await push.signOff(api);

    expect(register).toHaveBeenCalledExactlyOnceWith({
      token,
      platform: 'android',
      installSecret: INSTALL_SECRET,
      ...sent,
    });
    expect(signOff).not.toHaveBeenCalled();
    expect(server.owner).toBe('bob');
    expect(tokens.value()).toBe(token);
  });

  it('leaves the registration of the next account alone', async () => {
    const { client, account: alice, switchTo } = signedIn('alice');
    const { push, tokens, server, api, signOff } = setup();
    await push.register(alice, server.api(alice));
    await client.clearSession();
    const bob = switchTo('bob');
    await push.register(bob, server.api(bob));
    await push.signOff(api);

    expect(signOff).not.toHaveBeenCalled();
    expect(server.owner).toBe('bob');
    expect(tokens.value()).toBe(TOKEN);
  });

  it('finishes before the next account registers', async () => {
    const { client, account: alice, switchTo } = signedIn('alice');
    const { push, tokens, server } = setup();
    await push.register(alice, server.api(alice));
    await client.clearSession();
    const request = held();
    const signedOff = push.signOff({
      signOff: async () => {
        await request.pending;
        server.owner = undefined;
      },
    });
    const bob = switchTo('bob');
    const registered = push.register(bob, server.api(bob));
    await settle();
    expect(server.owner).toBe('alice');
    request.finish();
    await Promise.all([signedOff, registered]);

    expect(server.owner).toBe('bob');
    expect(tokens.value()).toBe(TOKEN);
  });
});
