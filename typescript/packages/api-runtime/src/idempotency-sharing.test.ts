import { afterEach, describe, expect, it, vi } from 'vitest';

import {
  createIdempotencyKeyStore,
  sendIdempotentMutation,
  type IdempotencyKeyStorage,
  type IdempotencyKeyStore,
  type MutationIntent,
  type StoredIdempotencyKey,
} from './idempotency.js';
import { ApiError, NetworkError } from './index.js';

const intent: MutationIntent = {
  account: 'account-a',
  operation: 'createNote',
  body: { title: 'standup' },
};

function apiError(status: number, code: string): ApiError {
  return new ApiError(
    { error: { code, message: 'failed', requestId: 'req-1', details: {} } },
    status,
  );
}

const lostResponse = () => new NetworkError('offline', 'req-1', null);

function counterKeys(prefix = 'key'): () => string {
  let next = 0;
  return () => {
    next += 1;
    return `${prefix}-${String(next)}`;
  };
}

function keyStore(storage?: IdempotencyKeyStorage, prefix?: string): IdempotencyKeyStore {
  return createIdempotencyKeyStore({
    ttlMs: 60_000,
    keyFactory: counterKeys(prefix),
    ...(storage === undefined ? {} : { storage }),
  });
}

function asyncStorage(): IdempotencyKeyStorage & {
  readonly saved: Map<string, StoredIdempotencyKey>;
} {
  const saved = new Map<string, StoredIdempotencyKey>();
  return {
    saved,
    get: (slot) => Promise.resolve().then(() => saved.get(slot) ?? null),
    set: (slot, value) =>
      Promise.resolve().then(() => {
        saved.set(slot, value);
      }),
    delete: (slot) =>
      Promise.resolve().then(() => {
        saved.delete(slot);
      }),
  };
}

function deferred<T>() {
  let resolve: (value: T) => void = () => undefined;
  let reject: (reason: Error) => void = () => undefined;
  const promise = new Promise<T>((onResolve, onReject) => {
    resolve = onResolve;
    reject = onReject;
  });
  return { promise, resolve, reject };
}

/** One request whose answer the test decides later. */
function openSend(keys: IdempotencyKeyStore, sent: string[]) {
  const answer = deferred<string>();
  const started = deferred<undefined>();
  const result = sendIdempotentMutation(keys, intent, (key) => {
    sent.push(key);
    started.resolve(undefined);
    return answer.promise;
  });
  return { answer, result, started: started.promise };
}

async function sendAndLose(keys: IdempotencyKeyStore, sent: string[]): Promise<void> {
  const send = openSend(keys, sent);
  send.answer.reject(lostResponse());
  await expect(send.result).rejects.toBeInstanceOf(NetworkError);
}

async function sendAndRefuse(
  keys: IdempotencyKeyStore,
  sent: string[],
  error: ApiError,
): Promise<void> {
  const send = openSend(keys, sent);
  send.answer.reject(error);
  await expect(send.result).rejects.toBe(error);
}

async function sendAndCommit(keys: IdempotencyKeyStore, sent: string[]): Promise<void> {
  const send = openSend(keys, sent);
  send.answer.resolve('created');
  await expect(send.result).resolves.toBe('created');
}

afterEach(() => {
  vi.unstubAllGlobals();
});

describe('a refused send beside a send with an unknown outcome', () => {
  it.each(['refused first', 'lost first'] as const)(
    'leaves the key for the retry, %s',
    async (order) => {
      const keys = keyStore();
      const sent: string[] = [];
      const lost = openSend(keys, sent);
      const refused = openSend(keys, sent);
      const refusal = apiError(400, 'validation_failed');
      const lose = async () => {
        lost.answer.reject(lostResponse());
        await expect(lost.result).rejects.toBeInstanceOf(NetworkError);
      };
      const refuse = async () => {
        refused.answer.reject(refusal);
        await expect(refused.result).rejects.toBe(refusal);
      };
      await (order === 'lost first' ? lose() : refuse());
      await (order === 'lost first' ? refuse() : lose());

      await sendAndCommit(keys, sent);

      expect(sent).toEqual(['key-1', 'key-1', 'key-1']);
    },
  );

  it('keeps the key when the retry of a lost response is unauthorized', async () => {
    const keys = keyStore();
    const sent: string[] = [];

    await sendAndLose(keys, sent);
    await sendAndRefuse(keys, sent, apiError(401, 'unauthorized'));
    await sendAndCommit(keys, sent);

    expect(sent).toEqual(['key-1', 'key-1', 'key-1']);
  });

  it('gives the next send a new key when the server refused the key itself', async () => {
    const storage = asyncStorage();
    const keys = keyStore(storage);
    const sent: string[] = [];

    await sendAndLose(keys, sent);
    await sendAndRefuse(keys, sent, apiError(409, 'idempotency_key_reused'));
    await sendAndCommit(keys, sent);

    expect(sent).toEqual(['key-1', 'key-1', 'key-2']);
    await vi.waitFor(() => {
      expect(storage.saved.size).toBe(0);
    });
  });

  it('does not take the key of a newer send away', async () => {
    const storage = asyncStorage();
    const keys = keyStore(storage);
    const sent: string[] = [];
    const slow = openSend(keys, sent);
    await slow.started;
    await sendAndCommit(keys, sent);
    await sendAndLose(keys, sent);

    slow.answer.resolve('replayed');
    await slow.result;
    await sendAndLose(keys, sent);
    await sendAndCommit(keyStore(storage, 'after-reload'), sent);

    expect(sent).toEqual(['key-1', 'key-1', 'key-2', 'key-2', 'key-2']);
  });
});

describe('storage that is slow or fails', () => {
  it('never gives a committed key to the next intent while its deletion runs', async () => {
    const storage = asyncStorage();
    const deletion = deferred<undefined>();
    const deleting = deferred<undefined>();
    const keys = keyStore({
      ...storage,
      delete: async (slot) => {
        deleting.resolve(undefined);
        await deletion.promise;
        await storage.delete(slot);
      },
    });
    const sent: string[] = [];
    const first = sendAndCommit(keys, sent);
    await deleting.promise;
    const second = openSend(keys, sent);
    deletion.resolve(undefined);
    await first;
    await second.started;

    expect(sent).toEqual(['key-1', 'key-2']);
    expect([...storage.saved.values()].map(({ key }) => key)).toEqual(['key-2']);
    second.answer.resolve('created');
    await second.result;
  });

  it('returns the answer of a committed write before storage deleted its key', async () => {
    const storage = asyncStorage();
    const deletion = deferred<undefined>();
    const keys = keyStore({ ...storage, delete: () => deletion.promise });

    await expect(sendAndCommit(keys, [])).resolves.toBeUndefined();
    deletion.resolve(undefined);
  });

  it('returns the answer of a committed write and never sends its key again when the deletion fails', async () => {
    const storage = asyncStorage();
    const keys = keyStore({ ...storage, delete: () => Promise.reject(new Error('locked')) });
    const sent: string[] = [];
    await sendAndCommit(keys, sent);
    await sendAndLose(keys, sent);

    expect(sent).toEqual(['key-1', 'key-2']);
  });

  it('retries a lost response with its key when storage dropped the write', async () => {
    const keys = keyStore({ get: () => null, set: () => undefined, delete: () => undefined });
    const sent: string[] = [];

    await sendAndLose(keys, sent);
    await sendAndCommit(keys, sent);

    expect(sent).toEqual(['key-1', 'key-1']);
  });
});

describe('two stores on one storage', () => {
  const inBothTabs = async (): Promise<string[]> => {
    const storage = asyncStorage();
    const sent: string[] = [];
    await Promise.all(['tab-a', 'tab-b'].map((tab) => sendAndLose(keyStore(storage, tab), sent)));
    return sent;
  };

  it('send one intent with one key', async () => {
    const [first, second] = await inBothTabs();

    expect(second).toBe(first);
  });

  it('send one intent with one key where the runtime has no Web Locks', async () => {
    vi.stubGlobal('navigator', {});

    const [first, second] = await inBothTabs();

    expect(second).toBe(first);
  });

  it('choose the key under a Web Lock, which other tabs share', async () => {
    const names: string[] = [];
    const request = async (name: string, work: () => Promise<unknown>) => {
      names.push(name);
      return work();
    };
    vi.stubGlobal('navigator', { locks: { request } });

    await inBothTabs();

    expect(names).toHaveLength(2);
    expect(new Set(names).size).toBe(1);
  });

  it('keep the key of a lost response after the other store committed', async () => {
    const storage = asyncStorage();
    const sent: string[] = [];
    const lost = keyStore(storage, 'tab-a');
    await sendAndLose(lost, sent);
    await sendAndCommit(keyStore(storage, 'tab-b'), sent);

    await sendAndCommit(lost, sent);

    expect(sent).toEqual(['tab-a-1', 'tab-a-1', 'tab-a-1']);
  });
});
