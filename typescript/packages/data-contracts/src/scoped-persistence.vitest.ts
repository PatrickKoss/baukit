import { describe, expect, it } from 'vitest';

import type { TransactionalStorageStore } from './contracts.js';
import {
  InMemoryScopedPersistenceRegistryStore,
  listScopedPersistenceRegistryEntries,
  recheckServerSubjectBeforeSyncAdoption,
} from './identity.js';
import { ScopedPersistenceLifecycle } from './scoped-lifecycle.js';
import type { ContractStoreFactory, ContractTestRecord } from './vitest.js';

/** Adapter seam for identity-transition tests that must reopen named stores. */
export interface ScopedPersistenceContractAdapter {
  open(storeName: string): Promise<TransactionalStorageStore<ContractTestRecord>>;
  /** Deletes a closed store the way the product's lifecycle `erase` hook does. */
  erase(storeName: string): Promise<void>;
  /**
   * Names every database or file on the device that belongs to the store, including SQLite's
   * `-wal` and `-shm` files. Read the disk or `indexedDB.databases()`, not your own bookkeeping.
   */
  remaining(storeName: string): Promise<readonly string[]>;
}

interface ContractPersistence {
  readonly store: TransactionalStorageStore<ContractTestRecord>;
  close(): Promise<void>;
}

const identityDigest = (value: string): Promise<string> =>
  Promise.resolve(value.endsWith(':account-e') ? 'e'.repeat(64) : 'f'.repeat(64));

/**
 * Registers the E -> F -> E ownership suite against an adapter capable of
 * reopening independent named databases.
 */
export function describeScopedPersistenceContract(
  makeAdapter: ContractStoreFactory<ScopedPersistenceContractAdapter>,
): void {
  describe('authenticated scoped persistence contract', () => {
    describeOfflineSwitchIsolation(makeAdapter);
    describeCorruptRegistryBlocking(makeAdapter);
    describeAdoptionRecheck(makeAdapter);
    describeSessionExpiryBlocking(makeAdapter);
    describeSignedOutDeletion(makeAdapter);
    describeSignedOutPurge(makeAdapter);
    describeActiveErasure(makeAdapter);
  });
}

async function writeSharedWithOutbox(
  store: TransactionalStorageStore<ContractTestRecord> | undefined,
  label: string,
  payload: number,
  operation: string,
): Promise<void> {
  await store?.withTransaction(async (transaction) => {
    await transaction.records.put({ id: 'shared', label, payload });
    await transaction.keyValues.set('outbox:pending', { entityId: 'shared', operation });
  });
}

function describeOfflineSwitchIsolation(
  makeAdapter: ContractStoreFactory<ScopedPersistenceContractAdapter>,
): void {
  it('isolates records and outbox writes across an offline E -> F -> E switch', async () => {
    const adapter = await makeAdapter();
    const events: string[] = [];
    const memory = {
      syncStatus: 'idle',
      pendingMutationView: 0,
      queryCacheEntries: 0,
      analyticsIdentity: undefined as string | undefined,
    };
    // No server hook is supplied: selecting either retained partition must stay fully local.
    const lifecycle = new ScopedPersistenceLifecycle<ContractPersistence>({
      namespace: 'contract-app',
      registry: new InMemoryScopedPersistenceRegistryStore(),
      digest: identityDigest,
      open: async ({ storeName, subject }) => {
        events.push(`open:${subject}`);
        const store = await adapter.open(storeName);
        return {
          store,
          close: async () => {
            events.push(`close:start:${subject}`);
            await store.close();
            events.push(`close:end:${subject}`);
          },
        };
      },
      resetUserScopedState: () => {
        events.push('reset');
        memory.syncStatus = 'idle';
        memory.pendingMutationView = 0;
        memory.queryCacheEntries = 0;
        memory.analyticsIdentity = undefined;
      },
    });

    const accountE = await lifecycle.selectSubject('account-e');
    expect(accountE).toBeDefined();
    await writeSharedWithOutbox(accountE?.persistence.store, 'account E', 1, 'put-e');
    memory.syncStatus = 'pending';
    memory.pendingMutationView = 1;
    memory.queryCacheEntries = 2;
    memory.analyticsIdentity = 'account-e';

    const accountF = await lifecycle.selectSubject('account-f');
    expect(accountF).toBeDefined();
    expect(await accountF?.persistence.store.records.get('shared')).toBeUndefined();
    expect(await accountF?.persistence.store.keyValues.get('outbox:pending')).toBeUndefined();
    expect(memory).toEqual({
      syncStatus: 'idle',
      pendingMutationView: 0,
      queryCacheEntries: 0,
      analyticsIdentity: undefined,
    });
    await writeSharedWithOutbox(accountF?.persistence.store, 'account F', 2, 'put-f');

    const accountEReturned = await lifecycle.selectSubject('account-e');
    expect(await accountEReturned?.persistence.store.records.get('shared')).toMatchObject({
      label: 'account E',
    });
    expect(await accountEReturned?.persistence.store.keyValues.get('outbox:pending')).toEqual({
      entityId: 'shared',
      operation: 'put-e',
    });
    expect(events.indexOf('close:end:account-e')).toBeLessThan(events.indexOf('open:account-f'));
    expect(events.indexOf('close:end:account-f')).toBeLessThan(
      events.lastIndexOf('open:account-e'),
    );

    await lifecycle.clear();
  });
}

function describeCorruptRegistryBlocking(
  makeAdapter: ContractStoreFactory<ScopedPersistenceContractAdapter>,
): void {
  it('blocks corrupt registry metadata before opening a domain store', async () => {
    const adapter = await makeAdapter();
    let opens = 0;
    const lifecycle = new ScopedPersistenceLifecycle<ContractPersistence>({
      namespace: 'contract-app',
      registry: new InMemoryScopedPersistenceRegistryStore('{truncated'),
      digest: identityDigest,
      open: async ({ storeName }) => {
        opens += 1;
        const store = await adapter.open(storeName);
        return { store, close: () => store.close() };
      },
      resetUserScopedState: () => undefined,
    });

    await expect(lifecycle.selectSubject('account-e')).rejects.toMatchObject({
      code: 'persistence_identity_mismatch',
    });
    expect(opens).toBe(0);
    expect(lifecycle.current()).toBeUndefined();
    expect(lifecycle.state).toMatchObject({ status: 'blocked', reason: 'identity-mismatch' });
  });
}

function describeAdoptionRecheck(
  makeAdapter: ContractStoreFactory<ScopedPersistenceContractAdapter>,
): void {
  it('leaves local data unchanged when the server subject fails the adoption recheck', async () => {
    const adapter = await makeAdapter();
    const lifecycle = new ScopedPersistenceLifecycle<ContractPersistence>({
      namespace: 'contract-app',
      registry: new InMemoryScopedPersistenceRegistryStore(),
      digest: identityDigest,
      open: async ({ storeName }) => {
        const store = await adapter.open(storeName);
        return { store, close: () => store.close() };
      },
      resetUserScopedState: () => undefined,
    });
    const accountE = await lifecycle.selectSubject('account-e');
    await accountE?.persistence.store.records.put({
      id: 'preserved',
      label: 'before adoption',
      payload: true,
    });
    const adopt = async (): Promise<void> => {
      await accountE?.persistence.store.records.put({
        id: 'preserved',
        label: 'after adoption',
        payload: false,
      });
    };

    await expect(
      recheckServerSubjectBeforeSyncAdoption({
        partitionSubject: 'account-e',
        readServerSubject: () => Promise.resolve('account-f'),
        adopt,
      }),
    ).rejects.toMatchObject({ code: 'persistence_identity_mismatch' });
    expect(await accountE?.persistence.store.records.get('preserved')).toMatchObject({
      label: 'before adoption',
    });
    await lifecycle.clear();
  });
}

function describeSessionExpiryBlocking(
  makeAdapter: ContractStoreFactory<ScopedPersistenceContractAdapter>,
): void {
  it('closes and blocks the active partition on terminal session expiry', async () => {
    const adapter = await makeAdapter();
    let opens = 0;
    const lifecycle = new ScopedPersistenceLifecycle<ContractPersistence>({
      namespace: 'contract-app',
      registry: new InMemoryScopedPersistenceRegistryStore(),
      digest: identityDigest,
      open: async ({ storeName }) => {
        opens += 1;
        const store = await adapter.open(storeName);
        return { store, close: () => store.close() };
      },
      resetUserScopedState: () => undefined,
    });
    await lifecycle.selectSubject('account-e');

    await lifecycle.handleSessionExpired('account-e');

    expect(opens).toBe(1);
    expect(lifecycle.current()).toBeUndefined();
    expect(lifecycle.state).toMatchObject({ status: 'blocked', reason: 'session-expired' });
  });
}

const CONTRACT_NAMESPACE = 'contract-app';
const UNUSED_FOR_MS = 1_000;

interface SharedDevice {
  readonly lifecycle: ScopedPersistenceLifecycle<ContractPersistence>;
  /** Signs in, writes a record and, with `operation`, an outbox entry. Returns the store name. */
  readonly use: (subject: string, operation?: string) => Promise<string>;
  readonly registered: () => Promise<readonly string[]>;
  readonly waitLongerThanThePurgeAge: () => void;
}

function sharedDevice(adapter: ScopedPersistenceContractAdapter): SharedDevice {
  const registry = new InMemoryScopedPersistenceRegistryStore();
  let now = Date.now();
  const lifecycle = new ScopedPersistenceLifecycle<ContractPersistence>({
    namespace: CONTRACT_NAMESPACE,
    registry,
    digest: identityDigest,
    now: () => now,
    open: async ({ storeName }) => {
      const store = await adapter.open(storeName);
      return { store, close: () => store.close() };
    },
    countUnsentChanges: async ({ storeName }) => {
      const store = await adapter.open(storeName);
      try {
        return (await store.keyValues.get('outbox:pending')) === undefined ? 0 : 1;
      } finally {
        await store.close();
      }
    },
    erase: ({ storeName }) => adapter.erase(storeName),
    resetUserScopedState: () => undefined,
  });
  return {
    lifecycle,
    use: async (subject, operation) => {
      const partition = await lifecycle.selectSubject(subject);
      if (partition === undefined) throw new Error(`The partition of ${subject} did not open.`);
      const { store } = partition.persistence;
      await store.records.put({ id: 'shared', label: subject, payload: 1 });
      await store.schemaMetadata.setSchemaMeta({ name: subject, version: 1 });
      if (operation !== undefined) {
        await store.keyValues.set('outbox:pending', { entityId: 'shared', operation });
      }
      return partition.storeName;
    },
    registered: async () => {
      const entries = await listScopedPersistenceRegistryEntries({
        namespace: CONTRACT_NAMESPACE,
        registry,
      });
      return entries.map(({ subject }) => subject);
    },
    waitLongerThanThePurgeAge: () => {
      now += UNUSED_FOR_MS;
    },
  };
}

async function expectUntouched(
  store: TransactionalStorageStore<ContractTestRecord> | undefined,
  subject: string,
  operation?: string,
): Promise<void> {
  expect(await store?.records.get('shared')).toMatchObject({ label: subject });
  expect(await store?.schemaMetadata.getSchemaMeta()).toEqual({ name: subject, version: 1 });
  expect(await store?.keyValues.get('outbox:pending')).toEqual(
    operation === undefined ? undefined : { entityId: 'shared', operation },
  );
}

async function expectNothingLeft(
  adapter: ScopedPersistenceContractAdapter,
  storeName: string,
): Promise<void> {
  expect(await adapter.remaining(storeName)).toEqual([]);
  const reopened = await adapter.open(storeName);
  expect((await reopened.records.list()).items).toEqual([]);
  expect(await reopened.keyValues.get('outbox:pending')).toBeUndefined();
  expect(await reopened.schemaMetadata.getSchemaMeta()).toBeUndefined();
  await reopened.close();
}

function describeSignedOutDeletion(
  makeAdapter: ContractStoreFactory<ScopedPersistenceContractAdapter>,
): void {
  it('deletes a signed-out account completely and only after the person confirmed', async () => {
    const adapter = await makeAdapter();
    const device = sharedDevice(adapter);
    const storeOfE = await device.use('account-e', 'put-e');
    const storeOfF = await device.use('account-f', 'put-f');
    expect(await adapter.remaining(storeOfE)).not.toEqual([]);

    expect(await device.lifecycle.listSignedOutPartitions()).toMatchObject([
      { subject: 'account-e', unsentChanges: { status: 'counted', count: 1 } },
    ]);
    expect(await device.lifecycle.deleteSignedOutPartition('account-e')).toEqual({
      status: 'unsent-changes',
      count: 1,
    });
    expect(await adapter.remaining(storeOfE)).not.toEqual([]);
    expect(
      await device.lifecycle.deleteSignedOutPartition('account-e', { discardUnsentChanges: true }),
    ).toEqual({ status: 'deleted' });

    expect(await device.registered()).toEqual(['account-f']);
    await expectNothingLeft(adapter, storeOfE);
    expect(await adapter.remaining(storeOfF)).not.toEqual([]);
    await expectUntouched(device.lifecycle.current()?.persistence.store, 'account-f', 'put-f');
    await device.lifecycle.clear();
  });
}

function describeSignedOutPurge(
  makeAdapter: ContractStoreFactory<ScopedPersistenceContractAdapter>,
): void {
  it('purges an old account without unsent changes and keeps one that has some', async () => {
    const adapter = await makeAdapter();
    const device = sharedDevice(adapter);
    const storeOfE = await device.use('account-e');
    await device.use('account-f', 'put-f');
    await device.lifecycle.clear();

    const early = await device.lifecycle.purgeSignedOutPartitions({ unusedForMs: UNUSED_FOR_MS });
    expect(early.deleted).toEqual([]);
    device.waitLongerThanThePurgeAge();
    const result = await device.lifecycle.purgeSignedOutPartitions({ unusedForMs: UNUSED_FOR_MS });

    expect(result.deleted).toEqual([{ subject: 'account-e', storeName: storeOfE }]);
    expect(result.kept).toMatchObject([{ subject: 'account-f', reason: 'unsent-changes' }]);
    expect(await device.registered()).toEqual(['account-f']);
    await expectNothingLeft(adapter, storeOfE);
    const accountF = await device.lifecycle.selectSubject('account-f');
    await expectUntouched(accountF?.persistence.store, 'account-f', 'put-f');
    await device.lifecycle.clear();
  });
}

function describeActiveErasure(
  makeAdapter: ContractStoreFactory<ScopedPersistenceContractAdapter>,
): void {
  it('leaves nothing of an erased active account and keeps the signed-out one', async () => {
    const adapter = await makeAdapter();
    const device = sharedDevice(adapter);
    await device.use('account-e', 'put-e');
    const storeOfF = await device.use('account-f', 'put-f');

    expect(await device.lifecycle.eraseActivePartition()).toBe(true);

    expect(await device.registered()).toEqual(['account-e']);
    await expectNothingLeft(adapter, storeOfF);
    const accountE = await device.lifecycle.selectSubject('account-e');
    await expectUntouched(accountE?.persistence.store, 'account-e', 'put-e');
    await device.lifecycle.clear();
  });
}
