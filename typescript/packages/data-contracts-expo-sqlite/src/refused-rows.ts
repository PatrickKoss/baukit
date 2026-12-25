import {
  type MaybePromise,
  type RefusedRow,
  type RefusedRowStore,
  type RowRefusal,
  type RowTransaction,
  StorageError,
} from '@baukit/data-contracts';

import type { SqliteStatements, SqliteTransaction } from './connection.js';
import { CREATE_REFUSED_ROWS_TABLE, write } from './statements.js';

interface PayloadRow {
  readonly payload: string;
}

const CONSTRAINT_REFUSALS: readonly (readonly [RegExp, RowRefusal])[] = [
  [/UNIQUE constraint failed/u, 'conflict'],
  [/FOREIGN KEY constraint failed/u, 'missing_reference'],
  [/(?:CHECK|NOT NULL) constraint failed/u, 'invalid'],
];

export class RefusedRowStatements implements RefusedRowStore {
  public constructor(
    private readonly statements: SqliteStatements,
    private readonly namespace: string,
  ) {}

  /** Creates the table if needed. Safe to call repeatedly. */
  public async initialize(): Promise<void> {
    await write(() => this.statements.exec(CREATE_REFUSED_ROWS_TABLE));
  }

  public async get(type: string, id: string): Promise<RefusedRow | undefined> {
    const row = await this.statements.get<PayloadRow>(
      'SELECT payload FROM baukit_refused_rows WHERE namespace = ? AND type = ? AND id = ?',
      this.namespace,
      type,
      id,
    );
    return row === undefined ? undefined : refusedRow(row);
  }

  public async put(row: RefusedRow): Promise<void> {
    await this.change(
      'INSERT INTO baukit_refused_rows (namespace, type, id, payload) VALUES (?, ?, ?, ?) ON CONFLICT(namespace, type, id) DO UPDATE SET payload = excluded.payload',
      row.type,
      row.id,
      JSON.stringify(row),
    );
  }

  public async delete(type: string, id: string): Promise<void> {
    await this.change(
      'DELETE FROM baukit_refused_rows WHERE namespace = ? AND type = ? AND id = ?',
      type,
      id,
    );
  }

  public async list(): Promise<readonly RefusedRow[]> {
    const rows = await this.statements.all<PayloadRow>(
      'SELECT payload FROM baukit_refused_rows WHERE namespace = ? ORDER BY type, id',
      this.namespace,
    );
    return rows.map(refusedRow);
  }

  public async clear(): Promise<void> {
    await this.change('DELETE FROM baukit_refused_rows WHERE namespace = ?');
  }

  private async change(source: string, ...params: readonly string[]): Promise<void> {
    await write(() => this.statements.run(source, this.namespace, ...params));
  }
}

/**
 * The transaction for `applyPulledRows` on an `ExpoSqliteConnection`. Create the table once with
 * `SqliteRefusedRowStore.initialize()`.
 */
export function sqliteRowTransaction(
  transaction: SqliteTransaction,
  namespace: string,
): RowTransaction<SqliteTransaction> {
  return {
    refusedRows: new RefusedRowStatements(transaction, namespace),
    attempt: <TResult>(work: (context: SqliteTransaction) => MaybePromise<TResult>) =>
      transaction.transaction(work),
  };
}

/**
 * Maps a constraint that refused a write to the reason. SQLite checks a `DEFERRABLE INITIALLY
 * DEFERRED` foreign key only at the commit, where it stops the whole pull. Use immediate ones, or
 * `foreignKeys: false`.
 */
export function sqliteRowRefusal(error: unknown): RowRefusal | undefined {
  if (error instanceof StorageError || !(error instanceof Error)) return undefined;
  const known = CONSTRAINT_REFUSALS.find(([pattern]) => pattern.test(error.message));
  return known?.[1] ?? sqliteRowRefusal(error.cause);
}

function refusedRow({ payload }: PayloadRow): RefusedRow {
  return JSON.parse(payload) as RefusedRow;
}
