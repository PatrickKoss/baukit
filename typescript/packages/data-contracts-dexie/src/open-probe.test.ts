import { StorageError } from '@baukit/data-contracts';
import { Dexie } from 'dexie';
import { IDBFactory } from 'fake-indexeddb';
import { describe, expect, it, vi } from 'vitest';

import { classifyDexieOpenFailure, type ProbeIndexedDBFactory } from './open-probe.js';

function namedError(name: string, message = name): Error {
  const error = new Error(message);
  error.name = name;
  return error;
}

function webkitOpenFailure(): Error {
  return new Dexie.OpenFailedError(
    'OpenFailedError',
    namedError('UnknownError', 'Unable to open database file on disk'),
  );
}

interface FakeOpenBehavior {
  readonly openError?: Error;
  readonly openBlocked?: boolean;
  readonly openNeverSettles?: boolean;
  readonly openAnswersAfter?: Promise<void>;
  readonly deleteNeverSettles?: boolean;
  readonly writeError?: Error;
}

function fakeFactory(behavior: FakeOpenBehavior, touched: string[] = []): ProbeIndexedDBFactory {
  return {
    open(name: string) {
      touched.push(`open:${name}`);
      const db = {
        objectStoreNames: { contains: () => true },
        createObjectStore: () => undefined,
        close: () => {
          touched.push(`close:${name}`);
        },
        transaction: () => {
          const tx = {
            error: behavior.writeError ?? null,
            oncomplete: null as ((event: unknown) => void) | null,
            onerror: null as ((event: unknown) => void) | null,
            onabort: null as ((event: unknown) => void) | null,
            objectStore: () => ({
              put: () => {
                const putReq = {
                  error: behavior.writeError ?? null,
                  onerror: null as ((event: unknown) => void) | null,
                };
                queueMicrotask(() => {
                  if (behavior.writeError !== undefined) {
                    putReq.onerror?.(new Event('error'));
                    tx.onabort?.(new Event('abort'));
                  } else {
                    tx.oncomplete?.(new Event('complete'));
                  }
                });
                return putReq;
              },
            }),
          };
          return tx;
        },
      };
      const request = {
        result: db,
        error: behavior.openError,
        onupgradeneeded: null as ((event: unknown) => void) | null,
        onblocked: null as ((event: unknown) => void) | null,
        onerror: null as ((event: unknown) => void) | null,
        onsuccess: null as ((event: unknown) => void) | null,
      };
      void (behavior.openAnswersAfter ?? Promise.resolve()).then(() => {
        if (behavior.openNeverSettles === true) {
          return;
        }
        if (behavior.openBlocked === true) {
          request.onblocked?.(new Event('blocked'));
          return;
        }
        if (behavior.openError !== undefined) {
          request.onerror?.(new Event('error'));
          return;
        }
        request.onsuccess?.(new Event('success'));
      });
      return request;
    },
    deleteDatabase(name: string) {
      touched.push(`delete:${name}`);
      const request = {
        onsuccess: null as ((event: unknown) => void) | null,
        onerror: null as ((event: unknown) => void) | null,
        onblocked: null as ((event: unknown) => void) | null,
      };
      queueMicrotask(() => {
        if (behavior.deleteNeverSettles !== true) {
          request.onsuccess?.(new Event('success'));
        }
      });
      return request;
    },
    databases: () => Promise.resolve([]),
  };
}

describe('classifyDexieOpenFailure', () => {
  interface Case {
    readonly label: string;
    readonly original: () => Error;
    readonly behavior: FakeOpenBehavior;
    readonly expectQuota: boolean;
    readonly expectProbed: boolean;
  }

  const cases: readonly Case[] = [
    {
      label: 'already QuotaExceededError skips probe and returns storage_quota_exceeded',
      original: () => namedError('QuotaExceededError'),
      behavior: {},
      expectQuota: true,
      expectProbed: false,
    },
    {
      label: 'non-UnknownError (VersionError) skips probe and keeps original',
      original: () => namedError('VersionError'),
      behavior: { writeError: namedError('QuotaExceededError') },
      expectQuota: false,
      expectProbed: false,
    },
    {
      label: 'probe write succeeds -> disk has space -> keeps original failure',
      original: webkitOpenFailure,
      behavior: {},
      expectQuota: false,
      expectProbed: true,
    },
    {
      label: 'probe write hits QuotaExceededError -> returns storage_quota_exceeded',
      original: webkitOpenFailure,
      behavior: { writeError: namedError('QuotaExceededError') },
      expectQuota: true,
      expectProbed: true,
    },
    {
      label: 'probe open hits QuotaExceededError -> returns storage_quota_exceeded',
      original: webkitOpenFailure,
      behavior: { openError: namedError('QuotaExceededError') },
      expectQuota: true,
      expectProbed: true,
    },
    {
      label: 'probe open hits UnknownError -> returns storage_quota_exceeded',
      original: webkitOpenFailure,
      behavior: { openError: namedError('UnknownError', 'Unable to open database file on disk') },
      expectQuota: true,
      expectProbed: true,
    },
    {
      label: 'probe write hits UnknownError -> returns storage_quota_exceeded',
      original: webkitOpenFailure,
      behavior: { writeError: namedError('UnknownError') },
      expectQuota: true,
      expectProbed: true,
    },
    {
      label: 'probe open is blocked -> doubt -> keeps original failure',
      original: webkitOpenFailure,
      behavior: { openBlocked: true },
      expectQuota: false,
      expectProbed: true,
    },
    {
      label: 'probe times out -> doubt -> keeps original failure',
      original: webkitOpenFailure,
      behavior: { openNeverSettles: true },
      expectQuota: false,
      expectProbed: true,
    },
    {
      label: 'probe fails with SecurityError -> doubt -> keeps original failure',
      original: webkitOpenFailure,
      behavior: { openError: namedError('SecurityError') },
      expectQuota: false,
      expectProbed: true,
    },
    {
      label: 'probe write fails with AbortError -> doubt -> keeps original failure',
      original: webkitOpenFailure,
      behavior: { writeError: namedError('AbortError') },
      expectQuota: false,
      expectProbed: true,
    },
  ];

  it.each(cases)('$label', async ({ original, behavior, expectQuota, expectProbed }) => {
    const touched: string[] = [];
    const cause = original();
    const result = await classifyDexieOpenFailure(cause, {
      indexedDB: fakeFactory(behavior, touched),
      probeBytes: 1024,
      timeoutMs: 25,
    });

    if (expectQuota) {
      expect(result).toBeInstanceOf(StorageError);
      expect((result as StorageError).code).toBe('storage_quota_exceeded');
    } else {
      expect(result).toBe(cause);
    }
    expect(touched.length > 0).toBe(expectProbed);
  });

  it('closes and deletes a probe database that opens after the time limit', async () => {
    const touched: string[] = [];
    let answerOpen = (): void => undefined;
    const openAnswersAfter = new Promise<void>((resolve) => {
      answerOpen = resolve;
    });
    const cause = webkitOpenFailure();

    const result = await classifyDexieOpenFailure(cause, {
      indexedDB: fakeFactory({ openAnswersAfter }, touched),
      timeoutMs: 5,
    });
    expect(result).toBe(cause);
    answerOpen();

    await vi.waitFor(() => {
      expect(touched.map((entry) => entry.split(':')[0])).toEqual(['open', 'close', 'delete']);
    });
  });

  it('keeps the answer when the probe database cannot be deleted', async () => {
    vi.useFakeTimers();
    try {
      const pending = classifyDexieOpenFailure(webkitOpenFailure(), {
        indexedDB: fakeFactory({
          writeError: namedError('QuotaExceededError'),
          deleteNeverSettles: true,
        }),
      });
      await vi.advanceTimersByTimeAsync(1_000);

      await expect(pending).resolves.toMatchObject({ code: 'storage_quota_exceeded' });
    } finally {
      vi.useRealTimers();
    }
  });

  it('writes and deletes a temporary database on real fake-indexeddb without touching the user database', async () => {
    const indexedDB = new IDBFactory();
    const userDb = new Dexie('user-data', { indexedDB });
    userDb.version(1).stores({ items: 'id' });
    await userDb.table('items').put({ id: 'keep-me' });
    userDb.close();

    const cause = webkitOpenFailure();
    const result = await classifyDexieOpenFailure(cause, {
      indexedDB,
      probeBytes: 64 * 1024,
      timeoutMs: 2_000,
    });

    expect(result).toBe(cause);
    const names = (await indexedDB.databases()).map(({ name }) => name);
    expect(names).toEqual(['user-data']);
  });

  it('removes stale probe databases from closed tabs while keeping concurrent active probes', async () => {
    const indexedDB = new IDBFactory();
    const now = 1_000_000;
    const staleName = `baukit-disk-probe-${String(now - 120_000)}-oldtab`;
    const activeName = `baukit-disk-probe-${String(now - 5_000)}-othertab`;

    const staleDb = new Dexie(staleName, { indexedDB });
    staleDb.version(1).stores({ probe: '' });
    await staleDb.open();
    staleDb.close();

    const activeDb = new Dexie(activeName, { indexedDB });
    activeDb.version(1).stores({ probe: '' });
    await activeDb.open();
    activeDb.close();

    await classifyDexieOpenFailure(webkitOpenFailure(), {
      indexedDB,
      probeBytes: 1024,
      now: () => now,
      staleAfterMs: 60_000,
    });

    const names = (await indexedDB.databases()).map(({ name }) => name);
    expect(names).toEqual([activeName]);
  });
});
