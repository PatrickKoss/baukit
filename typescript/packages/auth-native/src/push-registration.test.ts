import { describe, expect, it, vi } from 'vitest';

import {
  PushRegistration,
  storedInstallSecret,
  type PushDeviceRegistration,
  type PushDeviceSource,
} from './account.js';
import { memoryTokens, signedIn } from './test-support/accounts.js';

const INSTALL_SECRET = 'install-secret-0123456789abcdef';
const NEW = 'ExpoPushToken[new]';
const OLD = 'ExpoPushToken[old]';

function device(token: string | undefined, stored: string | null = null) {
  const source: PushDeviceSource = {
    platform: 'android',
    currentToken: () => Promise.resolve(token),
  };
  const tokens = memoryTokens(stored);
  const installSecret = () => Promise.resolve(INSTALL_SECRET);
  const registered: PushDeviceRegistration[] = [];
  const unregistered: string[] = [];
  const api = {
    register: (registration: PushDeviceRegistration) => {
      registered.push(registration);
      return Promise.resolve();
    },
    unregister: (removed: string) => {
      unregistered.push(removed);
      return Promise.resolve();
    },
  };
  const push = new PushRegistration({ source, tokens, installSecret });
  return { push, tokens, installSecret, registered, unregistered, api };
}

describe('PushRegistration', () => {
  const { account } = signedIn('alice');
  const expected = { token: NEW, platform: 'android', installSecret: INSTALL_SECRET };

  it('registers a first token and remembers it', async () => {
    const { push, tokens, registered, api } = device(NEW);
    await push.register(account, api);

    expect(registered).toEqual([expected]);
    expect(tokens.value()).toBe(NEW);
  });

  it('names the stored token when the platform replaced it', async () => {
    const { push, tokens, registered, api } = device(NEW, OLD);
    await push.register(account, api);

    expect(registered).toEqual([{ ...expected, previousToken: OLD }]);
    expect(tokens.value()).toBe(NEW);
  });

  it('registers an unchanged token again without a previous one', async () => {
    const { push, registered, api } = device(NEW, NEW);
    await push.register(account, api);

    expect(registered).toEqual([expected]);
  });

  it('does nothing without a push source or a token', async () => {
    const { push, tokens, installSecret, registered, api } = device(undefined);
    await push.register(account, api);
    await new PushRegistration({ tokens, installSecret }).register(account, api);

    expect(registered).toEqual([]);
  });

  it('keeps the stored token when the registration fails', async () => {
    const { push, tokens, api } = device(NEW, OLD);
    const offline = { ...api, register: () => Promise.reject(new Error('offline')) };

    await expect(push.register(account, offline)).rejects.toThrow('offline');
    expect(tokens.value()).toBe(OLD);
  });

  it('keeps the stored token and does not reject when the server cannot be reached', async () => {
    const { push, tokens, api } = device(OLD, OLD);
    const unregister = vi.fn(() => Promise.reject(new Error('offline')));
    await push.unregister(account, { ...api, unregister });

    expect(unregister).toHaveBeenCalledExactlyOnceWith(OLD);
    expect(tokens.value()).toBe(OLD);
  });

  it('forgets the stored token after the server removed the device', async () => {
    const { push, tokens, unregistered, api } = device(OLD, OLD);
    await push.unregister(account, api);

    expect(unregistered).toEqual([OLD]);
    expect(tokens.value()).toBeNull();
  });

  it('sends no request when nothing was registered', async () => {
    const { push, unregistered, api } = device(NEW);
    await push.unregister(account, api);

    expect(unregistered).toEqual([]);
  });
});

describe('storedInstallSecret', () => {
  it('creates one secret per install and reuses it', async () => {
    const values = new Map<string, string>();
    const storage = {
      get: (key: string) => Promise.resolve(values.get(key) ?? null),
      set: (key: string, value: string) => {
        values.set(key, value);
        return Promise.resolve();
      },
    };
    const installSecret = storedInstallSecret(storage, 'push-secret', () => crypto.randomUUID());

    const first = await installSecret();
    expect(first).toMatch(/^[0-9a-f]{64}$/);
    expect(values.get('push-secret')).toBe(first);
    await expect(installSecret()).resolves.toBe(first);
  });
});
