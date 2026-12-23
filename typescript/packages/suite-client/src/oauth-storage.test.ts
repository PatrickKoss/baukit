import type { SecureStoragePort } from '@baukit/auth-native';
import { InMemoryKeyValueStore, type KeyValueStore } from '@baukit/data-contracts';
import { OAuthSessionCoordinator } from '@baukit/integrations-client';
import { afterEach, beforeEach, describe, expect, expectTypeOf, it, vi } from 'vitest';
import {
  createSuiteOAuthStorage,
  deleteSuiteOAuthRecord,
  type SuiteKeyValuePort,
} from './index.js';
import { FakeSuiteServer, link, runtimeFixture, settle } from './test-support/fixture.js';

const NOW = Date.parse('2026-01-01T12:00:00Z');
const MINUTE = 60_000;
const owner = { product: 'alpha', subject: 'user-a' };
const session = {
  stateNonce: 'nonce',
  returnUrl: 'https://alpha.example/suite/linked',
  createdAt: NOW,
};

function memoryPort(entries = new Map<string, string>()) {
  const port: SuiteKeyValuePort = {
    get: (key) => Promise.resolve(entries.get(key) ?? null),
    set: (key, value) => {
      entries.set(key, value);
      return Promise.resolve();
    },
    delete: (key) => {
      entries.delete(key);
      return Promise.resolve();
    },
  };
  return { entries, port };
}

beforeEach(() => {
  vi.useFakeTimers({ toFake: ['Date'], now: NOW });
});
afterEach(() => {
  vi.useRealTimers();
});

describe('createSuiteOAuthStorage', () => {
  it('accepts the storage ports of data-contracts and auth-native', () => {
    expectTypeOf<KeyValueStore>().toExtend<SuiteKeyValuePort>();
    expectTypeOf<SecureStoragePort>().toExtend<SuiteKeyValuePort>();
  });

  it('keeps one record per account in a KeyValueStore', async () => {
    const port = new InMemoryKeyValueStore();
    const first = createSuiteOAuthStorage(port, owner);
    const second = createSuiteOAuthStorage(port, { ...owner, subject: 'user-b' });
    await first.save(session);

    await expect(first.load()).resolves.toEqual(session);
    await expect(second.load()).resolves.toBeNull();
    await second.clear();
    await expect(first.load()).resolves.toEqual(session);
    await first.clear();
    await expect(first.load()).resolves.toBeNull();
  });

  it('uses keys that native secure stores accept and that no two accounts share', async () => {
    const { entries, port } = memoryPort();
    for (const subject of ['auth0|a', 'auth0_7c_a', 'a.b', 'ü@example.com'])
      await createSuiteOAuthStorage(port, { product: 'alpha', subject }).save(session);

    expect(entries.size).toBe(4);
    for (const key of entries.keys()) expect(key).toMatch(/^[\w.-]+$/);
  });

  it('stores the nonce, the return URL and the start time, and nothing else', async () => {
    const { entries, port } = memoryPort();
    const extended = { ...session, accessToken: 'secret' };
    await createSuiteOAuthStorage(port, owner).save(extended);
    expect([...entries.values()]).toEqual([JSON.stringify(session)]);
  });

  it.each([
    '{',
    'null',
    '{"stateNonce":"nonce"}',
    '{"stateNonce":"n","returnUrl":"u","createdAt":null}',
  ])('starts a connect over the corrupt record %s', async (raw) => {
    const { entries, port } = memoryPort();
    const storage = createSuiteOAuthStorage(port, owner);
    await storage.save(session);
    for (const key of entries.keys()) entries.set(key, raw);

    const coordinator = new OAuthSessionCoordinator({
      storage,
      clock: { now: () => NOW + 1, schedule: () => () => undefined },
      timeoutMs: 10 * MINUTE,
      createStateNonce: () => 'next',
      validateReturnUrl: () => true,
      redirect: { authorize: () => Promise.resolve({ type: 'cancelled' }) },
    });
    await expect(
      coordinator.authorize({
        platform: 'web',
        returnUrl: session.returnUrl,
        createAuthorizationUrl: () => Promise.resolve('https://beta.example'),
      }),
    ).resolves.toEqual({ type: 'cancelled' });
    expect(entries.size).toBe(0);
  });

  it('deletes a record that the storage cannot read', async () => {
    const { entries, port } = memoryPort();
    const storage = createSuiteOAuthStorage(
      { ...port, get: () => Promise.reject(new TypeError('corrupt')) },
      owner,
    );
    await storage.save(session);
    await expect(storage.load()).resolves.toBeNull();
    expect(entries.size).toBe(0);
  });

  it('reports a storage that fails', async () => {
    const failure = () => Promise.reject(new Error('locked'));
    const storage = createSuiteOAuthStorage({ get: failure, set: failure, delete: failure }, owner);
    const expected = { code: 'suite_unavailable', cause: { message: 'locked' } };
    await expect(storage.load()).rejects.toMatchObject(expected);
    await expect(storage.save(session)).rejects.toMatchObject(expected);
    await expect(storage.clear()).rejects.toMatchObject(expected);
  });
});

describe('a started connection past its time limit', () => {
  it('is kept for ten minutes and then deleted by the next load', async () => {
    const { entries, port } = memoryPort();
    const storage = createSuiteOAuthStorage(port, owner);
    await storage.save(session);

    vi.setSystemTime(NOW + 10 * MINUTE - 1);
    await expect(storage.load()).resolves.toEqual(session);
    vi.setSystemTime(NOW + 10 * MINUTE);
    await expect(storage.load()).resolves.toBeNull();
    expect(entries.size).toBe(0);
  });

  it('is deleted too when the clock was set back since the start', async () => {
    const { entries, port } = memoryPort();
    const storage = createSuiteOAuthStorage(port, owner);
    await storage.save(session);

    vi.setSystemTime(NOW - MINUTE);
    await expect(storage.load()).resolves.toBeNull();
    expect(entries.size).toBe(0);
  });

  it('does not stop the next connect when its deletion fails', async () => {
    const { port } = memoryPort();
    const remove = vi
      .fn((key: string) => port.delete(key))
      .mockRejectedValueOnce(new Error('locked'));
    const storage = createSuiteOAuthStorage({ ...port, delete: remove }, owner);
    await storage.save(session);
    vi.setSystemTime(NOW + 11 * MINUTE);

    const runtime = runtimeFixture(new FakeSuiteServer(), { storage });
    void runtime.store.connect('beta');
    await settle();
    expect(remove).toHaveBeenCalled();
    await expect(
      runtime.session.handleRedirect(`${session.returnUrl}?state=uuid-1&request=request&code=code`),
    ).resolves.toEqual({ type: 'connected', requestId: 'request', link });
  });
});

describe('deleteSuiteOAuthRecord', () => {
  it('deletes the started connection of the named account only, also when repeated', async () => {
    const { entries, port } = memoryPort();
    const other = createSuiteOAuthStorage(port, { ...owner, subject: 'user-b' });
    await createSuiteOAuthStorage(port, owner).save(session);
    await other.save(session);

    await deleteSuiteOAuthRecord(port, owner);
    await deleteSuiteOAuthRecord(port, owner);

    expect(entries.size).toBe(1);
    await expect(other.load()).resolves.toEqual(session);
  });

  it('reports a storage that fails, so the caller can try again', async () => {
    const { port } = memoryPort();
    const failing = { ...port, delete: () => Promise.reject(new Error('locked')) };
    await expect(deleteSuiteOAuthRecord(failing, owner)).rejects.toMatchObject({
      code: 'suite_unavailable',
    });
  });
});
