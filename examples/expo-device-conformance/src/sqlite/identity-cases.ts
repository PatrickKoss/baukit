import { ignoreFailure } from '@baukit/async';
import {
  InMemoryScopedPersistenceRegistryStore,
  ScopedPersistenceLifecycle,
  recheckServerSubjectBeforeSyncAdoption,
} from '@baukit/data-contracts';
import { ExpoSqliteStore, expoSqlitePartitionStorage } from '@baukit/data-contracts-expo-sqlite';
import * as Crypto from 'expo-crypto';
import { Directory, Paths } from 'expo-file-system';
import * as SQLite from 'expo-sqlite';

import {
  assert,
  assertDeep,
  expectReject,
  errorCode,
  type ContractRecord,
  type Case,
} from './harness';

interface IdentityPersistence {
  readonly store: ExpoSqliteStore<ContractRecord>;
  close(): Promise<void>;
}

function identityDigest(value: string): Promise<string> {
  return Crypto.digestStringAsync(Crypto.CryptoDigestAlgorithm.SHA256, value);
}

async function openIdentityStore(storeName: string): Promise<ExpoSqliteStore<ContractRecord>> {
  const connection = await SQLite.openDatabaseAsync(`${storeName}.db`);
  const store = new ExpoSqliteStore<ContractRecord>(connection, 'identity', {
    closeDatabase: true,
  });
  await store.initialize();
  return store;
}

async function writeAccountE(store: ExpoSqliteStore<ContractRecord>): Promise<void> {
  await store.withTransaction(async (transaction) => {
    await transaction.records.put({
      id: 'shared',
      label: 'account E',
      payload: 1,
    });
    await transaction.keyValues.set('outbox:pending', 'mutation-e');
  });
}

async function deleteIdentityDatabases(names: ReadonlySet<string>): Promise<void> {
  await Promise.all(
    [...names].map((name) =>
      ignoreFailure(SQLite.deleteDatabaseAsync(`${name}.db`), 'the database may not exist'),
    ),
  );
}

function partitionFiles(storeName: string): string[] {
  return new Directory(Paths.document, 'SQLite')
    .list()
    .map(({ name }) => name)
    .filter((name) => name.startsWith(storeName));
}

const partitionStorage = expoSqlitePartitionStorage<ContractRecord>({
  openDatabase: (name) => SQLite.openDatabaseAsync(name),
  deleteDatabase: (name) => SQLite.deleteDatabaseAsync(name),
  namespace: 'identity',
  countUnsentChanges: async (store) =>
    (await store.keyValues.get('outbox:pending')) === undefined ? 0 : 1,
});

export const identityCases: readonly Case[] = [
  {
    name: 'real SQLite deletes a signed-out account and keeps the other one',
    run: async (): Promise<void> => {
      const databaseNames = new Set<string>();
      const lifecycle = new ScopedPersistenceLifecycle<ExpoSqliteStore<ContractRecord>>({
        ...partitionStorage,
        namespace: 'expo-deletion-conformance',
        registry: new InMemoryScopedPersistenceRegistryStore(),
        digest: identityDigest,
        open: async ({ storeName }) => {
          databaseNames.add(storeName);
          return openIdentityStore(storeName);
        },
        resetUserScopedState: () => undefined,
      });
      try {
        const accountE = await lifecycle.selectSubject('account-e');
        assert(accountE !== undefined, 'account E partition was not ready');
        await writeAccountE(accountE.persistence);
        const accountF = await lifecycle.selectSubject('account-f');
        assert(accountF !== undefined, 'account F partition was not ready');
        await accountF.persistence.records.put({
          id: 'shared',
          label: 'account F',
          payload: 2,
        });

        assertDeep(
          await lifecycle.deleteSignedOutPartition('account-e'),
          { status: 'unsent-changes', count: 1 },
          'account E was deleted with unsent changes',
        );
        assert(partitionFiles(accountE.storeName).length > 0, 'account E lost its files');
        assertDeep(
          await lifecycle.deleteSignedOutPartition('account-e', {
            discardUnsentChanges: true,
          }),
          { status: 'deleted' },
          'the confirmed deletion failed',
        );
        assertDeep(partitionFiles(accountE.storeName), [], 'account E left files on the device');
        await partitionStorage.erase({
          subject: 'account-e',
          storeName: accountE.storeName,
        });
        assertDeep(
          await accountF.persistence.records.get('shared'),
          { id: 'shared', label: 'account F', payload: 2 },
          'deleting account E changed account F',
        );
        await lifecycle.clear();
      } finally {
        await deleteIdentityDatabases(databaseNames);
      }
    },
  },
  {
    name: 'real SQLite offline E to F to E identity isolation',
    run: async (): Promise<void> => {
      const databaseNames = new Set<string>();
      const events: string[] = [];
      let resetCount = 0;
      const lifecycle = new ScopedPersistenceLifecycle<IdentityPersistence>({
        namespace: 'expo-conformance',
        registry: new InMemoryScopedPersistenceRegistryStore(),
        digest: identityDigest,
        open: async ({ storeName, subject }) => {
          databaseNames.add(storeName);
          events.push(`open:${subject}`);
          const store = await openIdentityStore(storeName);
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
          resetCount += 1;
        },
      });
      try {
        const accountE = await lifecycle.selectSubject('account-e');
        assert(accountE !== undefined, 'account E partition was not ready');
        await writeAccountE(accountE.persistence.store);
        const accountF = await lifecycle.selectSubject('account-f');
        assert(accountF !== undefined, 'account F partition was not ready');
        assert(
          (await accountF.persistence.store.records.get('shared')) === undefined,
          'account F read account E data',
        );
        assert(
          (await accountF.persistence.store.keyValues.get('outbox:pending')) === undefined,
          'account F read account E outbox',
        );
        await accountF.persistence.store.records.put({
          id: 'shared',
          label: 'account F',
          payload: 2,
        });
        const accountEReturned = await lifecycle.selectSubject('account-e');
        assert(accountEReturned !== undefined, 'account E return partition was not ready');
        assertDeep(
          await accountEReturned.persistence.store.records.get('shared'),
          { id: 'shared', label: 'account E', payload: 1 },
          'account E data changed across account F',
        );
        assert(
          (await accountEReturned.persistence.store.keyValues.get('outbox:pending')) ===
            'mutation-e',
          'account E outbox changed across account F',
        );
        assert(
          events.indexOf('close:end:account-e') < events.indexOf('open:account-f'),
          'account F opened before account E closed',
        );
        assert(resetCount >= 3, 'user-scoped memory was not reset');
        await lifecycle.clear();
      } finally {
        await deleteIdentityDatabases(databaseNames);
      }
    },
  },
  {
    name: 'real SQLite corrupt-registry blocking',
    run: async (): Promise<void> => {
      const databaseNames = new Set<string>();
      try {
        let opens = 0;
        const corrupt = new ScopedPersistenceLifecycle<ExpoSqliteStore<ContractRecord>>({
          namespace: 'expo-corrupt-conformance',
          registry: new InMemoryScopedPersistenceRegistryStore('{broken'),
          digest: identityDigest,
          open: async ({ storeName }) => {
            opens += 1;
            return openIdentityStore(storeName);
          },
          resetUserScopedState: () => undefined,
        });
        const cause = await expectReject(
          corrupt.selectSubject('account-e'),
          'corrupt identity registry',
        );
        assert(
          errorCode(cause) === 'persistence_identity_mismatch',
          'corrupt registry error code mismatch',
        );
        assert(opens === 0, 'corrupt registry opened a domain database');
      } finally {
        await deleteIdentityDatabases(databaseNames);
      }
    },
  },
  {
    name: 'real SQLite session expiry and server-subject mismatch block',
    run: async (): Promise<void> => {
      const databaseNames = new Set<string>();
      let adopted = false;
      const lifecycle = new ScopedPersistenceLifecycle<ExpoSqliteStore<ContractRecord>>({
        namespace: 'expo-expiry-conformance',
        registry: new InMemoryScopedPersistenceRegistryStore(),
        digest: identityDigest,
        open: async ({ storeName }) => {
          databaseNames.add(storeName);
          return openIdentityStore(storeName);
        },
        resetUserScopedState: () => undefined,
      });
      try {
        const accountE = await lifecycle.selectSubject('account-e');
        assert(accountE !== undefined, 'account E partition was not ready');
        await accountE.persistence.records.put({
          id: 'preserved',
          label: 'before sync',
          payload: true,
        });
        const cause = await expectReject(
          recheckServerSubjectBeforeSyncAdoption({
            partitionSubject: 'account-e',
            readServerSubject: () => Promise.resolve('account-f'),
            adopt: () => {
              adopted = true;
            },
          }),
          'server subject mismatch',
        );
        assert(
          errorCode(cause) === 'persistence_identity_mismatch',
          'server mismatch error code mismatch',
        );
        assert(!adopted, 'sync adoption ran after a subject mismatch');
        assertDeep(
          await accountE.persistence.records.get('preserved'),
          { id: 'preserved', label: 'before sync', payload: true },
          'server mismatch changed local data',
        );
        await lifecycle.handleSessionExpired('account-e');
        assert(
          lifecycle.state.status === 'blocked' && lifecycle.state.reason === 'session-expired',
          'terminal expiry did not block persistence',
        );
        assert(lifecycle.current() === undefined, 'expired persistence remained available');
      } finally {
        await deleteIdentityDatabases(databaseNames);
      }
    },
  },
];
