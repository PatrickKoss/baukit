import { CodedError } from '@baukit/type-guards';
import { describe, expect, it, vi } from 'vitest';

import {
  createIdempotencyKeyStore,
  isIdempotencyKeyExpired,
  sendIdempotentMutation,
  type IdempotencyKeyStorage,
  type StoredIdempotencyKey,
} from './idempotency.js';
import { ApiError, createApiFetch, IDEMPOTENCY_KEY_HEADER, NetworkError } from './index.js';

const TTL_MS = 1_000;
const intent = { account: 'account-a', operation: 'createNote', body: { title: 'standup' } };
const EXPIRED = { code: 'idempotency_key_expired' };

function device() {
  const saved = new Map<string, StoredIdempotencyKey>();
  const storage: IdempotencyKeyStorage = {
    get: (slot) => Promise.resolve(saved.get(slot) ?? null),
    set: (slot, value) => {
      saved.set(slot, value);
      return Promise.resolve();
    },
    delete: (slot) => {
      saved.delete(slot);
      return Promise.resolve();
    },
  };
  const clock = { now: 0 };
  let minted = 0;
  const openStore = (options: { storage?: IdempotencyKeyStorage } = { storage }) =>
    createIdempotencyKeyStore({
      ttlMs: TTL_MS,
      now: () => clock.now,
      keyFactory: () => {
        minted += 1;
        return `key-${String(minted)}`;
      },
      ...options,
    });
  return { clock, openStore };
}

function serverRefusal(): ApiError {
  return new ApiError(
    {
      error: {
        code: 'idempotency_key_expired',
        message: 'failed',
        requestId: 'req-1',
        details: {},
      },
    },
    409,
  );
}

describe('a key that runs out while its write is in doubt', () => {
  it.each([
    ['in the storage', undefined],
    ['in memory', {}],
  ])('fails once and then starts a new write, with keys %s', async (_, options) => {
    const { clock, openStore } = device();
    const keys = openStore(options);
    await expect(keys.keyFor(intent)).resolves.toBe('key-1');

    clock.now = TTL_MS - 1;
    await expect(keys.keyFor(intent)).resolves.toBe('key-1');
    clock.now = TTL_MS;
    await expect(keys.keyFor(intent)).rejects.toMatchObject(EXPIRED);
    await expect(keys.keyFor(intent)).resolves.toBe('key-2');
    await expect(keys.keyFor(intent)).resolves.toBe('key-2');
  });

  it('sends nothing when the error comes', async () => {
    const { clock, openStore } = device();
    const keys = openStore();
    const send = vi.fn(() => Promise.reject(new NetworkError('offline', 'req-1', null)));
    await expect(sendIdempotentMutation(keys, intent, send)).rejects.toBeInstanceOf(NetworkError);

    clock.now = TTL_MS;
    await expect(sendIdempotentMutation(keys, intent, send)).rejects.toMatchObject(EXPIRED);
    expect(send).toHaveBeenCalledOnce();
  });

  it('tells every call that waits for the key', async () => {
    const { clock, openStore } = device();
    const keys = openStore();
    await keys.keyFor(intent);
    clock.now = TTL_MS;

    const results = await Promise.allSettled([keys.keyFor(intent), keys.keyFor(intent)]);
    expect(results.map((result) => result.status)).toEqual(['rejected', 'rejected']);
  });

  it('tells it again after a restart that came before the next write', async () => {
    const { clock, openStore } = device();
    await openStore().keyFor(intent);
    clock.now = TTL_MS;
    await expect(openStore().keyFor(intent)).rejects.toMatchObject(EXPIRED);

    const restarted = openStore();
    await expect(restarted.keyFor(intent)).rejects.toMatchObject(EXPIRED);
    await expect(restarted.keyFor(intent)).resolves.toBe('key-2');
    await expect(openStore().keyFor(intent)).resolves.toBe('key-2');
  });

  it('tells it also after a rejection, because the rejected send can hide a try that wrote', async () => {
    const { clock, openStore } = device();
    const keys = openStore();
    const written: (string | null)[] = [];
    const apiFetch = createApiFetch({
      baseUrl: 'https://api.example.com',
      environment: 'test',
      retry: { methods: ['POST'], sleep: () => Promise.resolve() },
      fetch: (input, init) => {
        const request = new Request(input, init);
        if (written.length > 0) return Promise.resolve(new Response(null, { status: 403 }));
        written.push(request.headers.get(IDEMPOTENCY_KEY_HEADER));
        return Promise.resolve(new Response(null, { status: 502 }));
      },
    });
    const send = (key: string) =>
      apiFetch('/notes', { method: 'POST', headers: { [IDEMPOTENCY_KEY_HEADER]: key } });

    await expect(sendIdempotentMutation(keys, intent, send)).rejects.toMatchObject({ status: 403 });
    expect(written).toEqual(['key-1']);
    clock.now = TTL_MS;
    await expect(sendIdempotentMutation(keys, intent, send)).rejects.toMatchObject(EXPIRED);
  });

  it('says nothing about a key whose write succeeded', async () => {
    const { clock, openStore } = device();
    const keys = openStore();
    await sendIdempotentMutation(keys, intent, () => Promise.resolve('created'));
    clock.now = TTL_MS;

    await expect(keys.keyFor(intent)).resolves.toBe('key-2');
  });
});

describe('a key that the server no longer answers for', () => {
  it('goes to the caller once, and the next send is a new write with a new key', async () => {
    const { openStore } = device();
    const keys = openStore();
    const send = vi
      .fn<(key: string) => Promise<string>>()
      .mockRejectedValueOnce(serverRefusal())
      .mockResolvedValueOnce('created');

    await expect(sendIdempotentMutation(keys, intent, send)).rejects.toSatisfy(
      isIdempotencyKeyExpired,
    );
    expect(send.mock.calls).toEqual([['key-1']]);
    await expect(sendIdempotentMutation(keys, intent, send)).resolves.toBe('created');
    expect(send.mock.calls).toEqual([['key-1'], ['key-2']]);
  });
});

describe('isIdempotencyKeyExpired', () => {
  it('knows the error of the client and of the server, and no other', () => {
    expect(isIdempotencyKeyExpired(new CodedError('idempotency_key_expired'))).toBe(true);
    expect(isIdempotencyKeyExpired(serverRefusal())).toBe(true);
    expect(isIdempotencyKeyExpired(new CodedError('account_changed'))).toBe(false);
    expect(isIdempotencyKeyExpired(new NetworkError('offline', 'req-1', null))).toBe(false);
  });
});
