import { ApiError, HttpError, MockFetch, createApiFetch } from '@baukit/api-runtime';
import { InMemoryStore } from '@baukit/data-contracts';
import { isRecord, isString } from '@baukit/type-guards';
import { afterEach, describe, expect, it, vi } from 'vitest';

import { SyncNetworkError, SyncRateLimitError, SyncTransportError } from './error.js';
import {
  countUnsentRequests,
  createRequestQueue,
  type AskedRequestKind,
  type RequestQueueOptions,
} from './requests.js';
import { SyncScheduler, type SyncSchedulerEnvironment } from './scheduler.js';

interface Note {
  readonly text: string;
}
interface Bodies {
  readonly note: Note;
}

const kind: AskedRequestKind<Note> = {
  version: 1,
  decode: (value) =>
    isRecord(value) && isString(value['text']) && value['text'] !== ''
      ? { text: value['text'] }
      : undefined,
  send: () => Promise.resolve(),
  isApplied: () => Promise.resolve('unknown'),
};

function open(
  overrides: Partial<AskedRequestKind<Note>> = {},
  options: Partial<RequestQueueOptions<Bodies>> = {},
) {
  const storage = new InMemoryStore();
  const queue = createRequestQueue<Bodies>({
    storage,
    partition: crypto.randomUUID(),
    account: { subject: 'profile-a', tokenSubject: undefined },
    currentSubject: () => 'profile-a',
    kinds: { note: { ...kind, ...overrides } },
    repeatForMs: 1000,
    ...options,
  });
  const states = () => {
    const snapshot = queue.getSnapshot();
    return snapshot.status === 'ready' ? snapshot.requests.map(({ state }) => state) : snapshot;
  };
  return { queue, storage, states };
}

const note = { kind: 'note', body: { text: 'hello' } } as const;
const INDEX_KEY = 'baukit.requests/index';
const never = () => new Promise<never>(() => undefined);
const environment: SyncSchedulerEnvironment = {
  isActive: () => true,
  subscribeActive: () => () => undefined,
  subscribeOnline: () => () => undefined,
  setInterval: (callback, milliseconds) => setInterval(callback, milliseconds),
  clearInterval: (timer) => {
    clearInterval(timer as NodeJS.Timeout);
  },
};
const inSeconds = (seconds: number) => new Date(Date.now() + seconds * 1000).toISOString();

afterEach(() => {
  vi.unstubAllGlobals();
});

describe('createRequestQueue', () => {
  it('is loading until the storage was read', async () => {
    const { queue } = open();
    expect(queue.getSnapshot()).toEqual({ status: 'loading' });

    await vi.waitFor(() => {
      expect(queue.getSnapshot()).toEqual({ status: 'ready', requests: [] });
    });
  });

  it('keeps the snapshot object while nothing changes', async () => {
    const { queue } = open();
    await queue.add(note);
    const before = queue.getSnapshot();

    expect(await queue.discard('missing')).toBe(false);

    expect(queue.getSnapshot()).toBe(before);
  });

  it('rejects a body that it could not read again, and stores nothing', async () => {
    const { queue, storage } = open();

    await expect(queue.add({ kind: 'note', body: { text: '' } })).rejects.toMatchObject({
      code: 'request_body_invalid',
    });
    expect(await countUnsentRequests(storage)).toBe(0);
  });

  it('overwrites nothing when the stored list is damaged', async () => {
    const { queue, storage } = open();
    await vi.waitFor(() => {
      expect(queue.getSnapshot().status).toBe('ready');
    });
    const damaged = { format: 99 };
    await storage.keyValues.set(INDEX_KEY, damaged);

    const unreadable = { code: 'request_queue_unreadable' };
    await expect(queue.add(note)).rejects.toMatchObject(unreadable);
    await expect(queue.run()).rejects.toMatchObject({ cause: unreadable });
    await expect(countUnsentRequests(storage)).rejects.toMatchObject(unreadable);
    expect(await storage.keyValues.get(INDEX_KEY)).toEqual(damaged);
  });

  it('ends a send that ignores its signal after the time limit and goes on with other lanes', async () => {
    const send = vi.fn<() => Promise<unknown>>().mockImplementationOnce(never);
    const { queue, states } = open({ send }, { sendTimeoutMs: 20 });
    await queue.add(note);
    await queue.add({ ...note, lane: 'other' });

    await expect(queue.run()).rejects.toBeInstanceOf(SyncNetworkError);

    expect(send).toHaveBeenCalledTimes(2);
    expect(states()).toEqual(['uncertain']);
  });

  it('ends a run by its signal, also while another run has the turn', async () => {
    const { queue } = open({ send: never });
    await queue.add(note);
    const first = new AbortController();
    const second = new AbortController();
    const running = queue.run(first.signal);
    const waiting = queue.run(second.signal);

    second.abort();
    await expect(waiting).rejects.toMatchObject({ retryable: false });
    first.abort();
    await expect(running).rejects.toMatchObject({ retryable: false });
  });

  it('reports a failed onSent and still removes the request', async () => {
    const failure = new Error('view not loaded');
    const reportError = vi.fn();
    const { queue, states } = open({ onSent: () => Promise.reject(failure) }, { reportError });
    await queue.add(note);

    await queue.run();

    expect(states()).toEqual([]);
    await vi.waitFor(() => {
      expect(reportError).toHaveBeenCalledExactlyOnceWith(failure);
    });
  });

  it.each([
    [
      'an answer whose number of attempts nobody knows',
      new HttpError(new Response(null, { status: 422 }), null),
    ],
    ['an error of the app', new Error('body not readable')],
  ])('does not call a request refused after %s', async (_case, error) => {
    const { queue, states } = open({ send: () => Promise.reject(error) });
    await queue.add(note);

    await Promise.allSettled([queue.run()]);

    expect(states()).toHaveLength(1);
    expect(states()).not.toContain('refused');
  });

  it('refuses work after it closed and leaves the storage open', async () => {
    const { queue, storage } = open();
    await queue.close();
    await queue.close();

    await expect(queue.add(note)).rejects.toMatchObject({ code: 'storage_closed' });
    await expect(queue.run()).rejects.toMatchObject({ code: 'storage_closed' });
    expect(await countUnsentRequests(storage)).toBe(0);
  });

  it.each([0, -1, Number.NaN, Infinity])('rejects %s as repeatForMs', (repeatForMs) => {
    expect(() => open({}, { repeatForMs })).toThrow(RangeError);
  });

  it('rejects with advice when the runtime has no crypto.randomUUID', async () => {
    const { queue } = open();
    vi.stubGlobal('crypto', {});

    await expect(queue.add(note)).rejects.toThrow('expo-crypto');
  });
});

describe('the retry after a run', () => {
  it('comes from the scheduler', async () => {
    const error = new ApiError(
      { error: { code: 'busy', message: 'busy', requestId: 'r', details: {} } },
      503,
    );
    const send = vi.fn(() => Promise.resolve()).mockRejectedValueOnce(error);
    const { queue, states } = open({ send });
    const scheduler = new SyncScheduler(() => queue.run(), environment, {
      retry: { delayMs: () => 0 },
    });
    await queue.add(note);

    await scheduler.requestFollowUp();

    await vi.waitFor(() => {
      expect(states()).toEqual([]);
    });
    expect(send).toHaveBeenCalledTimes(2);
  });

  it('waits until the time that isApplied names, and the request keeps its state', async () => {
    const wait = new SyncRateLimitError('not yet', inSeconds(20), null);
    let now = Date.now();
    const { queue, states } = open(
      {
        send: () => Promise.reject(new Error('unclear')),
        isApplied: () => Promise.reject(wait),
      },
      { now: () => now },
    );
    await queue.add(note);
    await Promise.allSettled([queue.run()]);
    now += 2000;

    await expect(queue.run()).rejects.toBe(wait);

    expect(states()).toEqual(['uncertain']);
  });

  it('takes the first time of several lanes, and no request leaves before its server allows it', async () => {
    const transport = new MockFetch();
    const fetch = createApiFetch({
      baseUrl: 'https://api.example.test',
      environment: 'test',
      retry: false,
      fetch: transport.fetch,
    });
    const own = new SyncRateLimitError('not yet', inSeconds(5), null);
    const { queue, states } = open({
      send: ({ body }) =>
        body.text === 'own' ? Promise.reject(own) : fetch('/busy', { method: 'POST' }),
    });
    transport.enqueue(new Response(null, { status: 503, headers: { 'retry-after': '30' } }));
    await queue.add({ ...note, lane: 'a' });
    await queue.add({ kind: 'note', body: { text: 'own' }, lane: 'b' });

    await expect(queue.run()).rejects.toBe(own);
    await expect(queue.run()).rejects.toBe(own);

    expect(transport.requests).toHaveLength(1);
    expect(states()).toEqual(['uncertain', 'uncertain']);
  });

  it('does not come before the time of the only lane that failed', async () => {
    const wait = new SyncRateLimitError('not yet', inSeconds(20), null);
    const { queue } = open({
      send: ({ body }) => (body.text === 'own' ? Promise.reject(wait) : Promise.resolve()),
    });
    await queue.add({ kind: 'note', body: { text: 'own' }, lane: 'a' });
    await queue.add({ ...note, lane: 'b' });

    await expect(queue.run()).rejects.toBe(wait);
  });

  it('keeps a retryable error before one that no retry helps', async () => {
    const retryable = new SyncTransportError('later', true);
    const final = new SyncTransportError('never', false);
    const { queue } = open({
      send: ({ body }) => Promise.reject(body.text === 'final' ? final : retryable),
    });
    await queue.add({ kind: 'note', body: { text: 'final' }, lane: 'a' });
    await queue.add({ ...note, lane: 'b' });

    await expect(queue.run()).rejects.toBe(retryable);
  });
});

describe('startOver', () => {
  const damaged = { format: 1, entries: 'none' };
  const entryKey = (id: string) => `baukit.requests/entry/${id}`;

  it('deletes entries that no index names, keeps other keys and tells the other queues', async () => {
    const partition = crypto.randomUUID();
    const { queue, storage } = open({}, { partition });
    const other = open({}, { storage, partition });
    const id = await queue.add(note);
    await storage.keyValues.set('own', 'kept');
    await storage.keyValues.set(INDEX_KEY, damaged);
    await expect(other.queue.run()).rejects.toThrow();

    await expect(queue.startOver()).resolves.toBe(true);

    expect(await storage.keyValues.get(entryKey(id))).toBeUndefined();
    expect(await storage.keyValues.get('own')).toBe('kept');
    await vi.waitFor(() => {
      expect(other.queue.getSnapshot()).toEqual({ status: 'ready', requests: [] });
    });
  });

  it.each([
    ['damaged', damaged],
    ['newer', { format: 2 }],
  ])('tells a list that is %s by its reason', async (reason, index) => {
    const storage = new InMemoryStore();
    await storage.keyValues.set(INDEX_KEY, index);
    const { queue } = open({}, { storage });

    await vi.waitFor(() => {
      expect(queue.getSnapshot()).toMatchObject({ status: 'unreadable', reason });
    });
  });

  it('does not call a list damaged when the storage failed', async () => {
    const failure = new Error('locked');
    const storage = { withTransaction: () => Promise.reject(failure) };
    const { queue } = open({}, { storage });

    await vi.waitFor(() => {
      expect(queue.getSnapshot()).toEqual({
        status: 'unreadable',
        reason: 'storage',
        cause: failure,
      });
    });
    await expect(queue.startOver()).rejects.toBe(failure);
  });
});

describe('what a run checks itself', () => {
  it('sends and marks nothing for another account, whatever the client of the app does', async () => {
    const send = vi.fn(() => Promise.resolve());
    const { queue } = open({ send }, { currentSubject: () => 'profile-b' });
    const id = await queue.add(note);

    await expect(queue.run()).rejects.toMatchObject({ kind: 'auth' });

    expect(send).not.toHaveBeenCalled();
    await expect(queue.withdraw(id)).resolves.toBe(true);
  });

  it('uses one new key for a request in a run when the server refuses that one too', async () => {
    const code = 'idempotency_key_expired';
    const expired = new ApiError(
      { error: { code, message: code, requestId: 'r', details: {} } },
      409,
    );
    const send = vi
      .fn(() => Promise.resolve())
      .mockRejectedValueOnce(expired)
      .mockRejectedValueOnce(expired);
    const { queue, states } = open({ send, isApplied: () => Promise.resolve('not-applied') });
    await queue.add(note);

    await expect(queue.run()).rejects.toMatchObject({ retryable: false });

    expect(send).toHaveBeenCalledTimes(2);
    expect(states()).toEqual(['uncertain']);
  });

  it('ignores a late answer to the old key after another process sent with a new one', async () => {
    const unsent = createApiFetch({
      baseUrl: 'https://api.example.test',
      environment: 'test',
      sessionSubject: () => undefined,
    });
    const account = { subject: 'profile-a', tokenSubject: undefined };
    let answer: () => void = () => undefined;
    const answered = new Promise<void>((resolve) => {
      answer = resolve;
    });
    const slow = open({
      send: () => answered.then(() => unsent('/', { expectedAccount: account })),
    });
    const id = await slow.queue.add(note);
    const slowRun = slow.queue.run();
    await vi.waitFor(() => {
      expect(slow.states()).toEqual(['uncertain']);
    });
    const other = open(
      {
        send: () => Promise.reject(new Error('unclear')),
        isApplied: () => Promise.resolve('not-applied'),
      },
      { storage: slow.storage, now: () => Date.now() + 2000 },
    );
    await expect(other.queue.run()).rejects.toThrow('The stored request failed.');

    answer();
    await expect(slowRun).rejects.toMatchObject({ kind: 'auth' });

    await expect(slow.queue.withdraw(id)).resolves.toBe(false);
  });
});
