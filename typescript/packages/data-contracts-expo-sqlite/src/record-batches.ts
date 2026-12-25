import type { SQLiteBindValue } from 'expo-sqlite';

import type { SQLiteConnection } from './statements.js';
import { runInBoundary } from './transaction-level.js';

export interface SerializedRecord {
  readonly id: string;
  readonly payload: string;
}

/** Below the 999 variables that old SQLite builds allow in one statement. */
const RECORDS_PER_INSERT = 300;
const IDS_PER_DELETE = 900;

const BATCH_BOUNDARY = {
  begin: 'SAVEPOINT baukit_batch',
  commit: 'RELEASE baukit_batch',
  rollback: 'ROLLBACK TO baukit_batch; RELEASE baukit_batch',
};

const MAX_CODE_POINT = 0x10ffff;
const LAST_BEFORE_SURROGATES = 0xd7ff;
const FIRST_AFTER_SURROGATES = 0xe000;

/** Writes all records or none. Each ID may come only once. */
export function insertRecords(
  connection: SQLiteConnection,
  namespace: string,
  records: readonly SerializedRecord[],
): Promise<void> {
  return runChunks(connection, chunksOf(records, RECORDS_PER_INSERT), async (chunk) => {
    await connection.runAsync(
      `INSERT INTO baukit_records (namespace, id, payload) VALUES ${listOf('(?, ?, ?)', chunk.length)} ON CONFLICT(namespace, id) DO UPDATE SET payload = excluded.payload`,
      chunk.flatMap(({ id, payload }) => [namespace, id, payload]),
    );
  });
}

/** Deletes all records or none. */
export function deleteRecords(
  connection: SQLiteConnection,
  namespace: string,
  ids: readonly string[],
): Promise<void> {
  return runChunks(connection, chunksOf(ids, IDS_PER_DELETE), async (chunk) => {
    await connection.runAsync(
      `DELETE FROM baukit_records WHERE namespace = ? AND id IN (${listOf('?', chunk.length)})`,
      [namespace, ...chunk],
    );
  });
}

export interface IdRange {
  readonly condition: string;
  readonly params: readonly SQLiteBindValue[];
}

/** The IDs after `afterId` that start with `prefix`, as a range that SQLite finds in the index. */
export function idRange(prefix: string, afterId: string | undefined): IdRange {
  const lower =
    afterId === undefined
      ? { condition: 'id >= ?', params: [prefix] }
      : { condition: 'id > ?', params: [afterId] };
  const upper = prefixUpperBound(prefix);
  if (upper === undefined) return lower;
  return { condition: `${lower.condition} AND id < ?`, params: [...lower.params, upper] };
}

/** The smallest text above every text that starts with `prefix`, by code points. */
function prefixUpperBound(prefix: string): string | undefined {
  const points = Array.from(prefix, (character) => character.codePointAt(0) ?? 0);
  while (points.at(-1) === MAX_CODE_POINT) points.pop();
  const last = points.pop();
  if (last === undefined) return undefined;
  const next = last === LAST_BEFORE_SURROGATES ? FIRST_AFTER_SURROGATES : last + 1;
  return String.fromCodePoint(...points, next);
}

/** One statement is atomic by itself, several need a savepoint. */
async function runChunks<T>(
  connection: SQLiteConnection,
  chunks: readonly (readonly T[])[],
  run: (chunk: readonly T[]) => Promise<void>,
): Promise<void> {
  const runAll = async (): Promise<void> => {
    for (const chunk of chunks) await run(chunk);
  };
  if (chunks.length < 2) return runAll();
  return runInBoundary(BATCH_BOUNDARY, (source) => connection.execAsync(source), runAll);
}

function chunksOf<T>(items: readonly T[], size: number): T[][] {
  return Array.from({ length: Math.ceil(items.length / size) }, (_, index) =>
    items.slice(index * size, (index + 1) * size),
  );
}

function listOf(item: string, count: number): string {
  return Array.from({ length: count }, () => item).join(', ');
}
