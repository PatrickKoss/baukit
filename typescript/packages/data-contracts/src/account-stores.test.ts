import { describe, expect, expectTypeOf, it } from 'vitest';

import {
  accountStores,
  InMemoryScopedPersistenceRegistryStore,
  ScopedPersistenceLifecycle,
  type AccountStore,
  type OpenScopedPersistenceContext,
  type ScopedPersistenceLifecycleOptions,
} from './index.js';

const CONTEXT: OpenScopedPersistenceContext = {
  subject: 'profile-1',
  storeName: 'store-1',
};

describe('accountStores', () => {
  it('requires both signedOut and erased on every AccountStore', () => {
    expectTypeOf<{
      readonly name: string;
      readonly signedOut: 'kept';
    }>().not.toExtend<AccountStore>();
    expectTypeOf<{
      readonly name: string;
      readonly erased: 'nothing-stored';
    }>().not.toExtend<AccountStore>();
    expectTypeOf<{ readonly name: string }>().not.toExtend<AccountStore>();
    expectTypeOf<ReturnType<typeof accountStores>>().toExtend<
      Pick<
        ScopedPersistenceLifecycleOptions<{ close(): Promise<void> }>,
        'resetUserScopedState' | 'erase'
      >
    >();
  });

  it('runs signedOut resets in list order, skipping kept stores', async () => {
    const order: string[] = [];
    const hooks = accountStores([
      {
        name: 'cache',
        signedOut: async () => {
          await Promise.resolve();
          order.push('cache');
        },
        erased: 'nothing-stored',
      },
      {
        name: 'persisted',
        signedOut: 'kept',
        erased: () => {
          order.push('persisted-erased');
        },
      },
      {
        name: 'analytics',
        signedOut: () => {
          order.push('analytics');
        },
        erased: 'nothing-stored',
      },
    ]);

    await hooks.resetUserScopedState();
    expect(order).toEqual(['cache', 'analytics']);
  });

  it('runs erased hooks in list order with context, skipping nothing-stored', async () => {
    const calls: string[] = [];
    const hooks = accountStores([
      {
        name: 'memory',
        signedOut: () => {
          calls.push('memory-reset');
        },
        erased: 'nothing-stored',
      },
      {
        name: 'consent',
        signedOut: 'kept',
        erased: ({ subject }) => {
          calls.push(`consent:${subject}`);
        },
      },
      {
        name: 'partition',
        signedOut: 'kept',
        erased: async ({ storeName }) => {
          await Promise.resolve();
          calls.push(`partition:${storeName}`);
        },
      },
    ]);

    await hooks.erase(CONTEXT);
    expect(calls).toEqual(['consent:profile-1', 'partition:store-1']);
  });

  it('runs every remaining store when one fails and rethrows the single Error as-is', async () => {
    const ran: string[] = [];
    const boom = new Error('cache failed');
    const hooks = accountStores([
      {
        name: 'first',
        signedOut: () => {
          ran.push('first');
          throw boom;
        },
        erased: 'nothing-stored',
      },
      {
        name: 'second',
        signedOut: () => {
          ran.push('second');
        },
        erased: 'nothing-stored',
      },
    ]);

    await expect(hooks.resetUserScopedState()).rejects.toBe(boom);
    expect(ran).toEqual(['first', 'second']);
  });

  it('collects multiple failures into an AggregateError naming only the stores', async () => {
    const ran: string[] = [];
    const firstError = new Error('first failed');
    const secondError = new Error('second failed');
    const hooks = accountStores([
      {
        name: 'consent',
        signedOut: 'kept',
        erased: () => {
          ran.push('consent');
          return Promise.reject(firstError);
        },
      },
      {
        name: 'preferences',
        signedOut: 'kept',
        erased: () => {
          ran.push('preferences');
        },
      },
      {
        name: 'suite-connection',
        signedOut: 'kept',
        erased: () => {
          ran.push('suite-connection');
          throw secondError;
        },
      },
    ]);

    let caught: unknown;
    try {
      await hooks.erase(CONTEXT);
    } catch (error) {
      caught = error;
    }

    expect(ran).toEqual(['consent', 'preferences', 'suite-connection']);
    expect(caught).toBeInstanceOf(AggregateError);
    const aggregate = caught as AggregateError;
    expect(aggregate.errors).toEqual([firstError, secondError]);
    expect(aggregate.message).toContain('consent');
    expect(aggregate.message).toContain('suite-connection');
    expect(aggregate.message).not.toContain(CONTEXT.subject);
    expect(aggregate.message).not.toContain(CONTEXT.storeName);
  });

  it('integrates with ScopedPersistenceLifecycle: blocks next account on reset failure, resets others, and opens on retry', async () => {
    let failFirstStore = true;
    const resets: string[] = [];
    const opened: string[] = [];

    const hooks = accountStores([
      {
        name: 'failing-store',
        signedOut: () => {
          resets.push('failing-store');
          if (failFirstStore) {
            throw new Error('reset failed');
          }
        },
        erased: 'nothing-stored',
      },
      {
        name: 'other-store',
        signedOut: () => {
          resets.push('other-store');
        },
        erased: 'nothing-stored',
      },
    ]);

    const lifecycle = new ScopedPersistenceLifecycle({
      namespace: 'test-app',
      registry: new InMemoryScopedPersistenceRegistryStore(),
      open: ({ subject }) => {
        opened.push(subject);
        return Promise.resolve({ close: () => Promise.resolve() });
      },
      ...hooks,
    });

    await expect(lifecycle.selectSubject('user-a')).rejects.toThrow('reset failed');
    expect(resets).toEqual(['failing-store', 'other-store']);
    expect(opened).toEqual([]);
    expect(lifecycle.state.status).toBe('blocked');
    expect(lifecycle.current()).toBeUndefined();

    failFirstStore = false;
    const partition = await lifecycle.selectSubject('user-a');
    expect(partition?.subject).toBe('user-a');
    expect(opened).toEqual(['user-a']);
    expect(lifecycle.state.status).toBe('ready');
  });

  it('marks the active partition erased before resetUserScopedState throws in eraseActivePartition so the next transition deletes it', async () => {
    let failReset = false;
    const erasedSubjects: string[] = [];
    const registry = new InMemoryScopedPersistenceRegistryStore();

    const hooks = accountStores([
      {
        name: 'cache',
        signedOut: () => {
          if (failReset) throw new Error('reset failed during erasure');
        },
        erased: ({ subject }) => {
          erasedSubjects.push(subject);
        },
      },
    ]);

    const lifecycle = new ScopedPersistenceLifecycle({
      namespace: 'test-app',
      registry,
      open: () => Promise.resolve({ close: () => Promise.resolve() }),
      ...hooks,
    });

    await lifecycle.selectSubject('user-a');
    failReset = true;
    await expect(lifecycle.eraseActivePartition()).rejects.toThrow('reset failed during erasure');

    failReset = false;
    await lifecycle.selectSubject('user-b');
    expect(erasedSubjects).toEqual(['user-a']);
    expect(await lifecycle.listSignedOutPartitions()).toEqual([]);
  });
});
