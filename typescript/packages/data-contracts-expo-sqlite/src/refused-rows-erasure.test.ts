import { mkdtempSync, readdirSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

import {
  InMemoryScopedPersistenceRegistryStore,
  type RefusedRow,
  ScopedPersistenceLifecycle,
} from '@baukit/data-contracts';
import type { ContractTestRecord } from '@baukit/data-contracts/vitest';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';

import { ExpoSqliteStore, expoSqlitePartitionStorage } from './index.js';
import { NodeSqliteDatabase } from './testing.js';

const NAMESPACE = 'product';
const DAY = 86_400_000;
const SECRET = 'text of a refused row';
const REFUSED: RefusedRow = {
  type: 'note',
  id: 'a',
  revision: 1,
  content: { text: SECRET },
  refusal: 'invalid',
  refusedAt: 0,
  appVersion: '1.0.0',
};

let directory: string;
let now = 0;

beforeEach(() => {
  now = 0;
  directory = mkdtempSync(join(tmpdir(), 'baukit-refused-rows-'));
});

afterEach(() => {
  rmSync(directory, { recursive: true, force: true });
});

function openDatabase(name: string): Promise<NodeSqliteDatabase> {
  return Promise.resolve(new NodeSqliteDatabase(join(directory, name)));
}

function openPhone() {
  return new ScopedPersistenceLifecycle<ExpoSqliteStore<ContractTestRecord>>({
    namespace: NAMESPACE,
    registry: new InMemoryScopedPersistenceRegistryStore(),
    now: () => now,
    open: async ({ storeName }) => {
      const database = await openDatabase(`${storeName}.db`);
      const store = new ExpoSqliteStore<ContractTestRecord>(database, NAMESPACE, {
        closeDatabase: true,
      });
      await store.initialize();
      return store;
    },
    ...expoSqlitePartitionStorage<ContractTestRecord>({
      openDatabase,
      deleteDatabase: (name) => {
        rmSync(join(directory, name));
        return Promise.resolve();
      },
      namespace: NAMESPACE,
      countUnsentChanges: async (store) => (await store.records.list()).items.length,
    }),
    resetUserScopedState: () => undefined,
  });
}

function filesWithSecret(): string[] {
  return readdirSync(directory).filter((name) =>
    readFileSync(join(directory, name)).includes(SECRET),
  );
}

async function phoneWithRefusedRow() {
  const phone = openPhone();
  const partition = await phone.selectSubject('account-a');
  await partition?.persistence.refusedRows.put(REFUSED);
  expect(filesWithSecret()).toHaveLength(1);
  return phone;
}

describe('refused rows of an account', () => {
  it('disappear with the account', async () => {
    const phone = await phoneWithRefusedRow();
    await phone.selectSubject('account-b');
    await phone.handleProfileErased('account-a');
    expect(filesWithSecret()).toEqual([]);
    await phone.clear();
  });

  it('count as no unsent change and do not keep a signed-out partition', async () => {
    const phone = await phoneWithRefusedRow();
    await phone.selectSubject('account-b');
    now = 91 * DAY;
    const { deleted, kept } = await phone.purgeSignedOutPartitions({ unusedForMs: 90 * DAY });

    expect(deleted).toMatchObject([{ subject: 'account-a' }]);
    expect(kept).toEqual([]);
    expect(filesWithSecret()).toEqual([]);
    await phone.clear();
  });
});
