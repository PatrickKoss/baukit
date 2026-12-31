import { describe, expect, it, vi } from 'vitest';

import {
  InMemoryScopedPersistenceRegistryStore,
  listScopedPersistenceRegistryEntries,
  type ScopedPersistenceRegistryStore,
} from './identity.js';
import type { ScopedPersistenceLifecycleOptions } from './scoped-lifecycle-contracts.js';
import { ScopedPersistenceLifecycle } from './scoped-lifecycle.js';

const DAY = 86_400_000;
const START = 1_700_000_000_000;

interface Persistence {
  close(): Promise<void>;
}

interface Device {
  readonly lifecycle: ScopedPersistenceLifecycle<Persistence>;
  readonly registry: ScopedPersistenceRegistryStore;
  readonly unsent: Map<string, number | Error>;
  readonly erased: string[];
  readonly clock: { now: number };
}

const digest = (value: string): Promise<string> =>
  Promise.resolve((value.at(-1) ?? 'x').charCodeAt(0).toString(16).padStart(64, '0'));

function device(
  overrides: Partial<ScopedPersistenceLifecycleOptions<Persistence>> = {},
  registry: ScopedPersistenceRegistryStore = new InMemoryScopedPersistenceRegistryStore(),
): Device {
  const unsent = new Map<string, number | Error>();
  const erased: string[] = [];
  const clock = { now: START };
  const lifecycle = new ScopedPersistenceLifecycle<Persistence>({
    namespace: 'app',
    registry,
    digest,
    now: () => clock.now,
    open: () => Promise.resolve({ close: () => Promise.resolve() }),
    countUnsentChanges: ({ subject }) => {
      const count = unsent.get(subject) ?? 0;
      return count instanceof Error ? Promise.reject(count) : Promise.resolve(count);
    },
    erase: ({ subject }) => {
      erased.push(subject);
      return Promise.resolve();
    },
    resetUserScopedState: () => undefined,
    ...overrides,
  });
  return { lifecycle, registry, unsent, erased, clock };
}

async function signInInTurn({ lifecycle }: Device, ...subjects: readonly string[]): Promise<void> {
  for (const subject of subjects) await lifecycle.selectSubject(subject);
}

async function registered({ registry }: Device): Promise<readonly string[]> {
  const entries = await listScopedPersistenceRegistryEntries({ namespace: 'app', registry });
  return entries.map(({ subject }) => subject);
}

/** A phone whose registry stops taking changes once `failure` is set. */
function phoneWithLateRegistry() {
  const store = new InMemoryScopedPersistenceRegistryStore();
  const late: { failure?: () => Promise<never> } = {};
  const phone = device(
    {},
    {
      read: () => store.read(),
      write: (serialized) => late.failure?.() ?? store.write(serialized),
      withLock: (operation) => operation(),
    },
  );
  return { phone, late };
}

describe('listSignedOutPartitions', () => {
  it('reports unsent changes and unreadable partitions, without the active one', async () => {
    const phone = device();
    const locked = new Error('database is locked');
    phone.unsent.set('account-a', 3).set('account-b', locked);
    await signInInTurn(phone, 'account-a', 'account-b', 'account-c');

    expect(await phone.lifecycle.listSignedOutPartitions()).toEqual([
      {
        subject: 'account-a',
        storeName: expect.stringMatching(/^baukit-scoped-v1-/u) as string,
        lastUsedAt: START,
        unsentChanges: { status: 'counted', count: 3 },
      },
      {
        subject: 'account-b',
        storeName: expect.stringMatching(/^baukit-scoped-v1-/u) as string,
        lastUsedAt: START,
        unsentChanges: { status: 'unreadable', cause: locked },
      },
    ]);
  });

  it.each([-1, 1.5, Number.NaN])('does not trust the count %s', async (count) => {
    const phone = device();
    phone.unsent.set('account-a', count);
    await signInInTurn(phone, 'account-a', 'account-b');

    expect(await phone.lifecycle.listSignedOutPartitions()).toMatchObject([
      { unsentChanges: { status: 'unreadable' } },
    ]);
  });
});

describe('deleteSignedOutPartition', () => {
  it('asks before it deletes unsent changes', async () => {
    const phone = device();
    phone.unsent.set('account-a', 2);
    await signInInTurn(phone, 'account-a', 'account-b');

    expect(await phone.lifecycle.deleteSignedOutPartition('account-a')).toEqual({
      status: 'unsent-changes',
      count: 2,
    });
    expect(phone.erased).toEqual([]);
    expect(
      await phone.lifecycle.deleteSignedOutPartition('account-a', { discardUnsentChanges: true }),
    ).toEqual({ status: 'deleted' });
    expect(phone.erased).toEqual(['account-a']);
    expect(await registered(phone)).toEqual(['account-b']);
  });

  it('keeps an unreadable partition until the caller confirms', async () => {
    const phone = device();
    const cause = new Error('corrupt');
    phone.unsent.set('account-a', cause);
    await signInInTurn(phone, 'account-a', 'account-b');

    expect(await phone.lifecycle.deleteSignedOutPartition('account-a')).toEqual({
      status: 'unreadable',
      cause,
    });
    expect(phone.erased).toEqual([]);
  });

  it('never deletes the active partition or an unknown account', async () => {
    const phone = device();
    await signInInTurn(phone, 'account-a');
    const confirmed = { discardUnsentChanges: true } as const;

    expect(await phone.lifecycle.deleteSignedOutPartition('account-a', confirmed)).toEqual({
      status: 'active',
    });
    expect(await phone.lifecycle.deleteSignedOutPartition('account-z', confirmed)).toEqual({
      status: 'not-found',
    });
    expect(phone.erased).toEqual([]);
    expect(phone.lifecycle.current()?.subject).toBe('account-a');
  });

  it('leaves a partition alone that a sign-in or a sign-out still holds', async () => {
    const phone = device();
    await signInInTurn(phone, 'account-a', 'account-b');
    const beforeSignIn = phone.lifecycle.deleteSignedOutPartition('account-a');
    const signIn = phone.lifecycle.selectSubject('account-a');
    expect(await beforeSignIn).toEqual({ status: 'active' });
    await signIn;

    const beforeSignOut = phone.lifecycle.deleteSignedOutPartition('account-a');
    const signOut = phone.lifecycle.clear();
    expect(await beforeSignOut).toEqual({ status: 'active' });
    await signOut;
    expect(phone.erased).toEqual([]);
  });
});

describe('a partition whose registry entry could not be removed', () => {
  it('is deleted, says so and can be deleted again', async () => {
    const { phone, late } = phoneWithLateRegistry();
    await signInInTurn(phone, 'account-a', 'account-b');
    const readOnly = new Error('read-only storage');
    late.failure = () => Promise.reject(readOnly);

    expect(await phone.lifecycle.deleteSignedOutPartition('account-a')).toEqual({
      status: 'deleted',
      entryError: readOnly,
    });
    expect(phone.erased).toEqual(['account-a']);
    expect(await registered(phone)).toEqual(['account-a', 'account-b']);

    delete late.failure;
    expect(await phone.lifecycle.deleteSignedOutPartition('account-a')).toEqual({
      status: 'deleted',
    });
    expect(await registered(phone)).toEqual(['account-b']);
  });

  it('is deleted when the registry never answers', async () => {
    const { phone, late } = phoneWithLateRegistry();
    await signInInTurn(phone, 'account-a', 'account-b');
    late.failure = () => new Promise<never>(() => undefined);
    vi.useFakeTimers();
    try {
      const result = phone.lifecycle.deleteSignedOutPartition('account-a');
      await vi.advanceTimersByTimeAsync(5000);
      expect(await result).toEqual({
        status: 'deleted',
        entryError: expect.any(Error) as Error,
      });
    } finally {
      vi.useRealTimers();
    }
  });

  it('still rejects when the data itself could not be deleted', async () => {
    const busy = new Error('busy');
    const phone = device({ erase: () => Promise.reject(busy) });
    await signInInTurn(phone, 'account-a', 'account-b');

    await expect(phone.lifecycle.deleteSignedOutPartition('account-a')).rejects.toBe(busy);
  });

  it('is among the deleted ones of a purge', async () => {
    const { phone, late } = phoneWithLateRegistry();
    await signInInTurn(phone, 'account-a', 'account-b');
    const readOnly = new Error('read-only storage');
    late.failure = () => Promise.reject(readOnly);

    const result = await phone.lifecycle.purgeSignedOutPartitions({ unusedForMs: 0 });

    expect(result.deleted).toMatchObject([{ subject: 'account-a', entryError: readOnly }]);
    expect(result.kept).toEqual([]);
  });
});

describe('purgeSignedOutPartitions', () => {
  it('deletes old partitions without unsent changes and reports the others', async () => {
    const phone = device();
    const cause = new Error('unreadable file');
    phone.unsent.set('account-b', 1).set('account-c', cause);
    await signInInTurn(phone, 'account-a', 'account-b', 'account-c');
    phone.clock.now += 20 * DAY;
    await signInInTurn(phone, 'account-d', 'account-e');
    phone.clock.now += 10 * DAY;

    const result = await phone.lifecycle.purgeSignedOutPartitions({ unusedForMs: 30 * DAY });

    expect(result.deleted.map(({ subject }) => subject)).toEqual(['account-a']);
    expect(result.kept).toMatchObject([
      { subject: 'account-b', reason: 'unsent-changes', count: 1 },
      { subject: 'account-c', reason: 'recent' },
      { subject: 'account-d', reason: 'recent' },
    ]);
    phone.clock.now += 20 * DAY;
    const later = await phone.lifecycle.purgeSignedOutPartitions({ unusedForMs: 30 * DAY });
    expect(later.kept).toMatchObject([
      { subject: 'account-b', reason: 'unsent-changes' },
      { subject: 'account-c', reason: 'unreadable', cause },
    ]);
    expect(phone.erased).toEqual(['account-a', 'account-d']);
    expect(await registered(phone)).toEqual(['account-b', 'account-c', 'account-e']);
  });

  it('counts the age from the sign-out, not from the sign-in', async () => {
    const phone = device();
    await signInInTurn(phone, 'account-a');
    phone.clock.now += 40 * DAY;
    await phone.lifecycle.clear();

    const result = await phone.lifecycle.purgeSignedOutPartitions({ unusedForMs: 30 * DAY });

    expect(result.kept).toMatchObject([{ subject: 'account-a', reason: 'recent' }]);
  });

  it('keeps everything without a hook that counts unsent changes', async () => {
    const phone = device({ countUnsentChanges: undefined as never });
    await signInInTurn(phone, 'account-a', 'account-b');

    const result = await phone.lifecycle.purgeSignedOutPartitions({ unusedForMs: 0 });

    expect(result).toMatchObject({
      deleted: [],
      kept: [{ subject: 'account-a', reason: 'unreadable' }],
    });
  });

  it('starts the time of a partition an older version left behind', async () => {
    const storeName = `baukit-scoped-v1-${'61'.padStart(64, '0')}`;
    const older = JSON.stringify({
      version: 1,
      namespaces: [{ namespace: 'app', subjects: [{ subject: 'account-a', storeName }] }],
    });
    const phone = device({}, new InMemoryScopedPersistenceRegistryStore(older));

    const first = await phone.lifecycle.purgeSignedOutPartitions({ unusedForMs: DAY });
    phone.clock.now += DAY;
    const second = await phone.lifecycle.purgeSignedOutPartitions({ unusedForMs: DAY });

    expect(first.kept).toMatchObject([{ subject: 'account-a', reason: 'recent' }]);
    expect(second.deleted).toEqual([{ subject: 'account-a', storeName }]);
  });

  it('goes on after one partition fails to delete and retries it later', async () => {
    const busy = new Error('busy');
    const erase = vi.fn().mockRejectedValueOnce(busy).mockResolvedValue(undefined);
    const phone = device({ erase });
    await signInInTurn(phone, 'account-a', 'account-b', 'account-c');

    const first = await phone.lifecycle.purgeSignedOutPartitions({ unusedForMs: 0 });
    const second = await phone.lifecycle.purgeSignedOutPartitions({ unusedForMs: 0 });

    expect(first.kept).toMatchObject([
      { subject: 'account-a', reason: 'delete-failed', cause: busy },
    ]);
    expect(first.deleted.map(({ subject }) => subject)).toEqual(['account-b']);
    expect(second.deleted.map(({ subject }) => subject)).toEqual(['account-a']);
  });

  it.each([-1, Number.NaN, Number.POSITIVE_INFINITY])('refuses the age %s', async (unusedForMs) => {
    await expect(device().lifecycle.purgeSignedOutPartitions({ unusedForMs })).rejects.toThrow(
      RangeError,
    );
  });
});

it('opens local data when the time of use cannot be stored', async () => {
  const registry = new InMemoryScopedPersistenceRegistryStore();
  const phone = device({}, registry);
  await signInInTurn(phone, 'account-a');
  await phone.lifecycle.clear();
  vi.spyOn(registry, 'write').mockRejectedValue(new Error('storage is full'));

  expect(await phone.lifecycle.selectSubject('account-a')).toBeDefined();
});
