import { ignoreFailure } from '@baukit/async';
import { ExpoSqliteStore } from '@baukit/data-contracts-expo-sqlite';
import * as SQLite from 'expo-sqlite';

import { connectionCases } from './connection-cases';
import { differentialCases } from './differential-cases';
import { identityCases } from './identity-cases';
import { keyValueCases } from './key-value-cases';
import { queueCases } from './queue-cases';
import { recordBatchCases } from './record-batch-cases';
import { recordCases } from './record-cases';
import { refusedRowCases } from './refused-row-cases';
import { storageCases } from './storage-cases';
import { transactionCases } from './transaction-cases';
import type { Case, CaseContext, ContractRecord } from './harness';
import { checkReopening } from './reopening';

const DATABASE_NAME = 'baukit-contract.db';

// These cases mirror every case registered by @baukit/data-contracts/vitest.
// The small runner avoids bringing Vitest's Node runtime into a native app.
const cases: readonly Case[] = [
  ...keyValueCases,
  ...recordCases,
  ...recordBatchCases,
  ...transactionCases,
  ...queueCases,
  ...connectionCases,
  ...refusedRowCases,
  ...storageCases,
  ...identityCases,
  ...differentialCases,
];

function caseContext(database: SQLite.SQLiteDatabase): CaseContext {
  let namespaceSequence = 0;
  return {
    database,
    makeStore: async () => {
      namespaceSequence += 1;
      const store = new ExpoSqliteStore<ContractRecord>(
        database,
        `contract-${String(namespaceSequence)}`,
      );
      await store.initialize();
      return store;
    },
  };
}

async function failureOf({ name, run }: Case, context: CaseContext): Promise<string | undefined> {
  try {
    await run(context);
    return undefined;
  } catch (cause) {
    return `${name}: ${cause instanceof Error ? cause.message : String(cause)}`;
  }
}

export async function runConformance(): Promise<{ readonly passed: number }> {
  await ignoreFailure(SQLite.deleteDatabaseAsync(DATABASE_NAME), 'the database may not exist');
  const database = await SQLite.openDatabaseAsync(DATABASE_NAME);
  const context = caseContext(database);
  const failures: string[] = [];
  try {
    for (const testCase of cases) {
      const failure = await failureOf(testCase, context);
      if (failure !== undefined) failures.push(failure);
    }
  } finally {
    await database.closeAsync();
  }
  await checkReopening();
  if (failures.length > 0) throw new Error(failures.join('; '));
  return { passed: cases.length + 1 };
}
